//! Vẽ lớp phủ (mini monitor, thông báo nhỏ, trình chụp màn hình) bằng GDI+ có sẵn trong Windows: không thêm thư viện, chỉ nạp khi dùng.
use mw_core::tools::Rect;
use mw_win::desktop::{Image, Px, dib_header};
use mw_win::{Wide, log_status};
use std::ffi::c_void;
use std::path::Path;
use std::ptr::null_mut;
use std::sync::OnceLock;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::GdiPlus::*;
use windows::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow};
use windows::core::{GUID, PCWSTR, w};

#[derive(Clone, Copy)]
pub enum Face {
    Ui,
    Bold,
    Mono,
}

struct Fonts([*mut GpFontFamily; 3]);
unsafe impl Send for Fonts {}
unsafe impl Sync for Fonts {}

/// Khởi động GDI+ và nạp font của app từ trong exe.
fn fonts() -> &'static Fonts {
    static F: OnceLock<Fonts> = OnceLock::new();
    F.get_or_init(|| unsafe {
        let (mut token, mut all) = (0, null_mut());
        GdiplusStartup(&mut token, &GdiplusStartupInput { GdiplusVersion: 1, ..Default::default() }, null_mut());
        GdipNewPrivateFontCollection(&mut all);
        let files: [&'static [u8]; 3] = [
            include_bytes!("../../assets/fonts/BeVietnamPro-Regular.ttf"),
            include_bytes!("../../assets/fonts/BeVietnamPro-SemiBold.ttf"),
            include_bytes!("../../assets/fonts/JetBrainsMono-Medium.ttf"),
        ];
        for f in files {
            let s = GdipPrivateAddMemoryFont(all, f.as_ptr().cast(), f.len() as i32);
            if s != Ok {
                mw_core::log::error("font", s.0);
            }
        }
        let family = |name: PCWSTR| {
            let mut f = null_mut();
            let s = GdipCreateFontFamilyFromName(name, all, &mut f);
            if s != Ok {
                mw_core::log::error("font", format!("{}: {}", name.to_string().unwrap_or_default(), s.0));
                GdipCreateFontFamilyFromName(w!("Segoe UI"), null_mut(), &mut f);
            }
            f
        };
        Fonts([family(w!("Be Vietnam Pro")), family(w!("Be Vietnam Pro SemiBold")), family(w!("JetBrains Mono Medium"))])
    })
}

pub enum Shape<'a> {
    Rect(Rect),
    Round(Rect, f64),
    Ellipse(Rect),
    Lines(&'a [(f64, f64)]),
    Polygon(&'a [(f64, f64)]),
}

/// Ảnh 32 bit (alpha nhân sẵn) vừa vẽ được bằng GDI+, vừa chép được lên cửa sổ.
pub struct Canvas {
    pub w: i32,
    pub h: i32,
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    image: *mut GpBitmap,
    g: *mut GpGraphics,
}

const PARGB32: i32 = 0xE200B;
const RGB32: i32 = 0x22009;

impl Canvas {
    pub fn new(w: i32, h: i32) -> Option<Canvas> {
        fonts();
        let (w, h) = (w.max(1), h.max(1));
        unsafe {
            let dc = CreateCompatibleDC(None);
            let mut bits: *mut c_void = null_mut();
            let bmp = CreateDIBSection(Some(dc), &dib_header(w as usize, h as usize), DIB_RGB_COLORS, &mut bits, None, 0);
            let Result::Ok(bmp) = bmp else {
                let _ = DeleteDC(dc);
                return None;
            };
            let old = SelectObject(dc, bmp.into());
            let mut c = Canvas { w, h, dc, bmp, old, bits: bits.cast(), image: null_mut(), g: null_mut() };
            GdipCreateBitmapFromScan0(w, h, w * 4, PARGB32, Some(bits.cast()), &mut c.image);
            GdipGetImageGraphicsContext(c.image.cast(), &mut c.g);
            GdipSetSmoothingMode(c.g, SmoothingModeAntiAlias);
            GdipSetPixelOffsetMode(c.g, PixelOffsetModeHalf);
            GdipSetTextRenderingHint(c.g, TextRenderingHintAntiAlias);
            Some(c)
        }
    }

    pub fn from_image(img: &Image) -> Option<Canvas> {
        let mut c = Canvas::new(img.w as i32, img.h as i32)?;
        c.pixels().copy_from_slice(&img.px);
        Some(c)
    }

    pub fn pixels(&mut self) -> &mut [u32] {
        unsafe {
            GdipFlush(self.g, FlushIntentionSync);
            std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize)
        }
    }

    /// Cả ảnh tối đi một nửa (nền ngoài vùng chọn).
    pub fn darken(&mut self) {
        self.pixels().iter_mut().for_each(|p| *p = 0xff00_0000 | (*p >> 1 & 0x007f_7f7f));
    }

    pub fn clear(&mut self) {
        self.pixels().fill(0);
    }

    /// Chép một vùng từ ảnh cùng kích thước.
    pub fn copy(&self, src: &Canvas, r: Px) {
        unsafe {
            GdipFlush(self.g, FlushIntentionSync);
            let _ = BitBlt(self.dc, r.x, r.y, r.w, r.h, Some(src.dc), r.x, r.y, SRCCOPY);
            let _ = GdiFlush();
        }
    }

    pub fn clip(&self, r: Option<Px>) {
        unsafe {
            match r {
                Some(r) => GdipSetClipRectI(self.g, r.x, r.y, r.w, r.h, CombineModeReplace),
                None => GdipResetClip(self.g),
            };
        }
    }

    fn path(shape: &Shape, f: impl FnOnce(*mut GpPath)) {
        unsafe {
            let mut p = null_mut();
            GdipCreatePath(FillModeWinding, &mut p);
            let pts = |v: &[(f64, f64)]| v.iter().map(|(x, y)| PointF { X: *x as f32, Y: *y as f32 }).collect::<Vec<_>>();
            match shape {
                Shape::Rect(r) => _ = GdipAddPathRectangle(p, r.x as f32, r.y as f32, r.w as f32, r.h as f32),
                Shape::Ellipse(r) => _ = GdipAddPathEllipse(p, r.x as f32, r.y as f32, r.w as f32, r.h as f32),
                Shape::Round(r, radius) => {
                    let d = (radius * 2.0).min(r.w).min(r.h).max(0.1) as f32;
                    let (x, y, x2, y2) = (r.x as f32, r.y as f32, r.right() as f32 - d, r.bottom() as f32 - d);
                    GdipAddPathArc(p, x, y, d, d, 180.0, 90.0);
                    GdipAddPathArc(p, x2, y, d, d, 270.0, 90.0);
                    GdipAddPathArc(p, x2, y2, d, d, 0.0, 90.0);
                    GdipAddPathArc(p, x, y2, d, d, 90.0, 90.0);
                    GdipClosePathFigure(p);
                }
                Shape::Lines(v) => _ = GdipAddPathLine2(p, pts(v).as_ptr(), v.len() as i32),
                Shape::Polygon(v) => _ = GdipAddPathPolygon(p, pts(v).as_ptr(), v.len() as i32),
            }
            f(p);
            GdipDeletePath(p);
        }
    }

    fn brush(argb: u32, f: impl FnOnce(*mut GpBrush)) {
        unsafe {
            let mut b = null_mut();
            GdipCreateSolidFill(argb, &mut b);
            f(b.cast());
            GdipDeleteBrush(b.cast());
        }
    }

    fn pen(argb: u32, width: f64, f: impl FnOnce(*mut GpPen)) {
        unsafe {
            let mut p = null_mut();
            GdipCreatePen1(argb, width as f32, UnitPixel, &mut p);
            GdipSetPenLineJoin(p, LineJoinRound);
            GdipSetPenStartCap(p, LineCapRound);
            GdipSetPenEndCap(p, LineCapRound);
            f(p);
            GdipDeletePen(p);
        }
    }

    pub fn fill(&self, shape: Shape, argb: u32) {
        Self::path(&shape, |p| Self::brush(argb, |b| unsafe { _ = GdipFillPath(self.g, b, p) }));
    }

    pub fn stroke(&self, shape: Shape, argb: u32, width: f64) {
        Self::path(&shape, |p| Self::pen(argb, width, |pen| unsafe { _ = GdipDrawPath(self.g, pen, p) }));
    }

    /// Kích thước chữ; `max` = bề rộng tối đa trước khi xuống dòng.
    pub fn measure(&self, face: Face, size: f64, s: &str, max: f64) -> (f64, f64) {
        let mut out = RectF::default();
        with_font(face, size, |font, format| unsafe {
            let text = Wide::new(s);
            GdipMeasureString(self.g, text.p(), -1, font, &area(0.0, 0.0, max), format, &mut out, null_mut(), null_mut());
        });
        (out.Width as f64, out.Height as f64)
    }

    pub fn text(&self, face: Face, size: f64, s: &str, (x, y): (f64, f64), max: f64, argb: u32) {
        with_font(face, size, |font, format| {
            Self::brush(argb, |b| unsafe { _ = GdipDrawString(self.g, Wide::new(s).p(), -1, font, &area(x, y, max), format, b) })
        });
    }

    /// Chữ có viền, đọc được trên mọi nền phía sau.
    pub fn text_outlined(&self, face: Face, size: f64, s: &str, (x, y): (f64, f64), argb: u32, outline: u32) {
        unsafe {
            let mut p = null_mut();
            GdipCreatePath(FillModeWinding, &mut p);
            with_font(face, size, |_, format| {
                GdipAddPathString(p, Wide::new(s).p(), -1, fonts().0[face as usize], 0, size as f32, &area(x, y, 1e5), format);
            });
            // Vài nét mờ chồng nhau thành quầng tối dần ra ngoài.
            for (w, alpha) in [(0.34, 0x30), (0.22, 0x60), (0.11, 0xC0)] {
                Self::pen(outline & 0xff_ffff | alpha << 24, size * w, |pen| _ = GdipDrawPath(self.g, pen, p));
            }
            Self::brush(argb, |b| _ = GdipFillPath(self.g, b, p));
            GdipDeletePath(p);
        }
    }

    /// Chép vùng `r` lên cửa sổ.
    pub fn blit(&self, to: HDC, r: RECT) {
        unsafe {
            GdipFlush(self.g, FlushIntentionSync);
            let _ = BitBlt(to, r.left, r.top, r.right - r.left, r.bottom - r.top, Some(self.dc), r.left, r.top, SRCCOPY);
        }
    }

    /// Đưa cả ảnh lên cửa sổ lớp phủ (trong suốt theo từng pixel). `at` None = giữ nguyên vị trí.
    pub fn show(&self, h: HWND, at: Option<(i32, i32)>, alpha: u8) {
        let size = SIZE { cx: self.w, cy: self.h };
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: alpha, AlphaFormat: AC_SRC_ALPHA as u8, ..Default::default() };
        let pos = at.map(|(x, y)| POINT { x, y });
        unsafe {
            GdipFlush(self.g, FlushIntentionSync);
            let r = UpdateLayeredWindow(h, None, pos.as_ref().map(|p| p as *const _), Some(&size), Some(self.dc), Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA);
            log_status("overlay", r);
        }
    }

    /// Cắt một vùng thành ảnh để sao chép/lưu.
    pub fn export(&mut self, r: Px) -> Option<Image> {
        let (w, h) = (self.w as usize, self.h as usize);
        let (x0, y0) = (r.x.max(0) as usize, r.y.max(0) as usize);
        let (x1, y1) = (((r.x + r.w).max(0) as usize).min(w), ((r.y + r.h).max(0) as usize).min(h));
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let all = self.pixels();
        Some(Image { w: x1 - x0, h: y1 - y0, px: (y0..y1).flat_map(|y| all[y * w + x0..y * w + x1].iter().copied()).collect() })
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            GdipDeleteGraphics(self.g);
            GdipDisposeImage(self.image.cast());
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

fn area(x: f64, y: f64, max: f64) -> RectF {
    RectF { X: x as f32, Y: y as f32, Width: max as f32, Height: 1e5 }
}

fn with_font(face: Face, size: f64, f: impl FnOnce(*const GpFont, *const GpStringFormat)) {
    const MEASURE_TRAILING_SPACES: i32 = 0x800;
    unsafe {
        let (mut font, mut typographic, mut format) = (null_mut(), null_mut(), null_mut());
        GdipCreateFont(fonts().0[face as usize], size as f32, 0, UnitPixel, &mut font);
        GdipStringFormatGetGenericTypographic(&mut typographic);
        GdipCloneStringFormat(typographic, &mut format);
        let mut flags = 0;
        GdipGetStringFormatFlags(format, &mut flags);
        GdipSetStringFormatFlags(format, flags | MEASURE_TRAILING_SPACES);
        f(font, format);
        GdipDeleteStringFormat(format);
        GdipDeleteFont(font);
    }
}

/// Lưu PNG, hoặc JPEG chất lượng 92 nếu đuôi .jpg.
pub fn save(img: &Image, path: &Path) -> Result<(), String> {
    const PNG: GUID = GUID::from_u128(0x557cf406_1a04_11d3_9a73_0000f81ef32e);
    const JPEG: GUID = GUID::from_u128(0x557cf401_1a04_11d3_9a73_0000f81ef32e);
    const QUALITY: GUID = GUID::from_u128(0x1d5be4b5_fa4a_452d_9cdb_5db35105e7eb);
    fonts();
    let jpeg = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"));
    let mut quality = 92u32;
    let param = EncoderParameter { Guid: QUALITY, NumberOfValues: 1, Type: EncoderParameterValueTypeLong.0 as u32, Value: (&raw mut quality).cast() };
    let params = EncoderParameters { Count: 1, Parameter: [param] };
    let status = unsafe {
        let mut b = null_mut();
        GdipCreateBitmapFromScan0(img.w as i32, img.h as i32, img.w as i32 * 4, RGB32, Some(img.px.as_ptr().cast()), &mut b);
        let s = GdipSaveImageToFile(b.cast(), Wide::new(path).p(), if jpeg { &JPEG } else { &PNG }, if jpeg { &params } else { std::ptr::null() });
        GdipDisposeImage(b.cast());
        s
    };
    if status == Ok { Result::Ok(()) } else { Err(format!("{}: GDI+ {}", path.display(), status.0)) }
}
