//! Cửa sổ trên màn hình: liệt kê, khung thật, ghim trên cùng, cửa sổ dưới con trỏ, chụp màn hình.
use crate::{Result, process, text};
use mw_core::util::eq_ci;
use std::collections::{HashMap, HashSet};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::BOOL;

windows::core::link!("user32.dll" "system" fn HungWindowFromGhostWindow(ghost: HWND) -> HWND);

/// Hình chữ nhật theo pixel màn hình thật (app khai báo Per-Monitor DPI v2).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Px {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Px {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
}

impl From<RECT> for Px {
    fn from(r: RECT) -> Self {
        Px { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top }
    }
}

/// Duyệt mọi cửa sổ cấp cao nhất từ trên xuống dưới; trả false để dừng.
pub fn each_window(mut f: impl FnMut(HWND) -> bool) {
    unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> BOOL {
        let f = unsafe { &mut *(l.0 as *mut &mut dyn FnMut(HWND) -> bool) };
        f(h).into()
    }
    let mut dynf: &mut dyn FnMut(HWND) -> bool = &mut f;
    let _ = unsafe { EnumWindows(Some(cb), LPARAM((&raw mut dynf) as isize)) };
}

fn each_child(parent: HWND, mut f: impl FnMut(HWND) -> bool) {
    unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> BOOL {
        let f = unsafe { &mut *(l.0 as *mut &mut dyn FnMut(HWND) -> bool) };
        f(h).into()
    }
    let mut dynf: &mut dyn FnMut(HWND) -> bool = &mut f;
    let _ = unsafe { EnumChildWindows(Some(parent), Some(cb), LPARAM((&raw mut dynf) as isize)) };
}

pub fn class_name(h: HWND) -> String {
    let mut b = [0u16; 64];
    unsafe { GetClassNameW(h, &mut b) };
    text(&b)
}

pub fn title(h: HWND) -> String {
    let mut b = [0u16; 512];
    unsafe { GetWindowTextW(h, &mut b) };
    text(&b)
}

pub fn pid_of(h: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}

/// Cửa sổ chính của một app: đang hiện, không có chủ, có tiêu đề.
fn is_main(h: HWND) -> bool {
    unsafe { IsWindowVisible(h).as_bool() && GetWindow(h, GW_OWNER).unwrap_or_default().is_invalid() && GetWindowTextLengthW(h) > 0 }
}

pub fn pids_with_windows() -> HashSet<u32> {
    all_minimized_by_pid().into_keys().collect()
}

/// PID có cửa sổ → mọi cửa sổ chính của nó đều đang thu nhỏ hay không.
pub fn all_minimized_by_pid() -> HashMap<u32, bool> {
    let mut map = HashMap::new();
    each_window(|h| {
        if is_main(h) {
            let min = unsafe { IsIconic(h) }.as_bool();
            map.entry(pid_of(h)).and_modify(|m| *m &= min).or_insert(min);
        }
        true
    });
    map
}

/// PID có cửa sổ đang "Not responding".
pub fn hung_pids() -> HashSet<u32> {
    let mut set = HashSet::new();
    each_window(|h| {
        if unsafe { IsWindowVisible(h).as_bool() && IsHungAppWindow(h).as_bool() } {
            set.insert(pid_of(h));
        }
        true
    });
    set
}

/// PID thật của app sở hữu cửa sổ. App bị tạm dừng lâu bị coi là "Not Responding": khi người dùng bấm vào, Windows thay
/// cửa sổ thật bằng cửa sổ "ma" (lớp Ghost, thuộc dwm.exe), phải lần ngược về cửa sổ treo thật.
pub fn owner_pid(h: HWND) -> u32 {
    if class_name(h) == "Ghost" {
        let real = unsafe { HungWindowFromGhostWindow(h) };
        if !real.is_invalid() {
            return pid_of(real);
        }
    }
    pid_of(h)
}

/// Như [`owner_pid`], thêm khung cửa sổ của app Store (thuộc ApplicationFrameHost) → tiến trình app bên trong.
pub fn app_pid_of(h: HWND) -> u32 {
    let pid = owner_pid(h);
    if !process::path(pid).is_some_and(|p| eq_ci(mw_core::util::file_name(&p), "ApplicationFrameHost.exe")) {
        return pid;
    }
    let mut inner = 0;
    each_child(h, |c| {
        let cp = pid_of(c);
        if cp > 0 && cp != pid {
            inner = cp;
        }
        inner == 0
    });
    if inner > 0 { inner } else { pid }
}

pub fn foreground_pid() -> u32 {
    owner_pid(unsafe { GetForegroundWindow() })
}

/// Tiến trình đang giữ clipboard: tạm dừng nó thì app khác dán (Ctrl+V) sẽ bị treo.
pub fn clipboard_pids() -> HashSet<u32> {
    use windows::Win32::System::DataExchange::{GetClipboardOwner, GetOpenClipboardWindow};
    unsafe { [GetClipboardOwner(), GetOpenClipboardWindow()] }.into_iter().flatten().map(pid_of).filter(|p| *p > 0).collect()
}

/// Cửa sổ của Windows không nên ghim/chụp như một app (desktop, taskbar).
fn is_shell(h: HWND) -> bool {
    matches!(class_name(h).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
}

fn ex_style(h: HWND) -> WINDOW_EX_STYLE {
    WINDOW_EX_STYLE(unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) } as u32)
}

/// Cửa sổ app Store đã đóng/ẩn vẫn "visible" nhưng bị DWM che.
fn is_cloaked(h: HWND) -> bool {
    let mut v = 0u32;
    unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&raw mut v).cast(), 4) }.is_ok() && v != 0
}

#[derive(Clone, Debug)]
pub struct Window {
    pub hwnd: HWND,
    pub title: String,
    pub pid: u32,
    pub bounds: Px,
    pub topmost: bool,
}

pub fn describe(h: HWND) -> Window {
    Window { hwnd: h, title: title(h), pid: pid_of(h), bounds: bounds(h), topmost: is_topmost(h) }
}

/// Cửa sổ ứng dụng đang hiện, theo thứ tự trên → dưới.
pub fn windows(include_minimized: bool) -> Vec<Window> {
    let mut list = vec![];
    each_window(|h| {
        let app = is_main(h) && !ex_style(h).contains(WS_EX_TOOLWINDOW) && !is_cloaked(h) && !is_shell(h);
        if app && (include_minimized || !unsafe { IsIconic(h) }.as_bool()) {
            list.push(describe(h));
        }
        true
    });
    list
}

/// Khung cửa sổ đúng như nhìn thấy (không gồm vùng bóng đổ trong suốt của Windows 10/11).
pub fn bounds(h: HWND) -> Px {
    let mut r = RECT::default();
    unsafe {
        if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, (&raw mut r).cast(), size_of::<RECT>() as u32).is_err() {
            let _ = GetWindowRect(h, &mut r);
        }
    }
    r.into()
}

pub fn is_topmost(h: HWND) -> bool {
    ex_style(h).contains(WS_EX_TOPMOST)
}

/// Ghim/bỏ ghim luôn trên cùng. Trả false nếu Windows từ chối (vd. app chạy quyền Administrator).
pub fn set_topmost(h: HWND, on: bool) -> bool {
    let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
    let _ = unsafe { SetWindowPos(h, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
    is_topmost(h) == on
}

/// Cửa sổ app đang dùng (bỏ qua desktop/taskbar).
pub fn foreground() -> Option<HWND> {
    let h = unsafe { GetAncestor(GetForegroundWindow(), GA_ROOT) };
    (!h.is_invalid() && !is_shell(h)).then_some(h)
}

pub fn cursor() -> POINT {
    let mut p = POINT::default();
    let _ = unsafe { GetCursorPos(&mut p) };
    p
}

/// Cửa sổ app trên cùng dưới con trỏ chuột, dùng cho tâm ngắm "kéo thả để chọn app". Không dùng WindowFromPoint vì nó hay
/// trả về lớp phủ trong suốt của game/ghi hình hoặc cửa sổ đã đóng nhưng còn ẩn hình.
pub fn at_cursor(ignore: HWND) -> Option<HWND> {
    let p = cursor();
    let mut found = None;
    each_window(|h| {
        let ex = ex_style(h);
        let skip = h == ignore
            || unsafe { !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() }
            || ex.contains(WS_EX_TRANSPARENT) // click xuyên: chuột không chạm được cửa sổ này
            || (ex.contains(WS_EX_LAYERED) && fully_transparent(h))
            || is_cloaked(h)
            || (ex.contains(WS_EX_TOOLWINDOW) && unsafe { GetWindowTextLengthW(h) } == 0) // lớp phủ không tên
            || !bounds(h).contains(p.x, p.y);
        if !skip {
            found = (!is_shell(h)).then_some(h); // trỏ vào desktop/taskbar: không chọn gì
        }
        skip
    });
    found
}

fn fully_transparent(h: HWND) -> bool {
    let (mut alpha, mut flags) = (255u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS::default());
    unsafe { GetLayeredWindowAttributes(h, None, Some(&mut alpha), Some(&mut flags)) }.is_ok() && flags.contains(LWA_ALPHA) && alpha == 0
}

/// Nút chuột chính đang được giữ (tính cả trường hợp đổi nút cho người thuận tay trái).
pub fn primary_button_down() -> bool {
    unsafe {
        let vk = if GetSystemMetrics(SM_SWAPBUTTON) != 0 { VK_RBUTTON } else { VK_LBUTTON };
        GetAsyncKeyState(vk.0 as i32) < 0
    }
}

pub fn key_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(vk.0 as i32) < 0 }
}

/// Phím đang giữ, hoặc đã bấm từ lần hỏi trước (không sót lần bấm rất nhanh).
pub fn key_hit(vk: u32) -> bool {
    unsafe { GetAsyncKeyState(vk as i32) != 0 }
}

/// Toàn bộ màn hình ảo (mọi màn hình gộp lại), toạ độ có thể âm.
pub fn virtual_screen() -> Px {
    let m = |i| unsafe { GetSystemMetrics(i) };
    Px { x: m(SM_XVIRTUALSCREEN), y: m(SM_YVIRTUALSCREEN), w: m(SM_CXVIRTUALSCREEN), h: m(SM_CYVIRTUALSCREEN) }
}

/// (vùng cả màn hình, vùng làm việc trừ taskbar) của màn hình chứa điểm này.
pub fn monitor_at(x: i32, y: i32) -> (Px, Px) {
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { _ = GetMonitorInfoW(MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST), &mut mi) };
    (mi.rcMonitor.into(), mi.rcWork.into())
}

/// Ảnh 32 bit, mỗi pixel 0xAARRGGBB (byte B, G, R, A), từ trên xuống.
#[derive(Clone, Default)]
pub struct Image {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u32>,
}

impl Image {
    pub fn new(w: usize, h: usize) -> Self {
        Image { w, h, px: vec![0xff00_0000; w * h] }
    }
    /// Cắt một vùng, tự giới hạn trong ảnh. None nếu còn lại nhỏ hơn 2 pixel.
    pub fn crop(&self, x: i32, y: i32, w: i32, h: i32) -> Option<Image> {
        let (x0, y0) = (x.max(0) as usize, y.max(0) as usize);
        let (x1, y1) = (((x + w).max(0) as usize).min(self.w), ((y + h).max(0) as usize).min(self.h));
        if x1 < x0 + 2 || y1 < y0 + 2 {
            return None;
        }
        let px = (y0..y1).flat_map(|r| self.px[r * self.w + x0..r * self.w + x1].iter().copied()).collect();
        Some(Image { w: x1 - x0, h: y1 - y0, px })
    }
}

pub fn dib_header(w: usize, h: usize) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32), // âm: dòng đầu ở trên
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Chụp một vùng màn hình bằng GDI (CAPTUREBLT để lấy cả cửa sổ trong suốt).
pub fn capture(r: Px) -> Option<Image> {
    if r.is_empty() {
        return None;
    }
    let mut img = Image::new(r.w as usize, r.h as usize);
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, r.w, r.h);
        let old = SelectObject(mem, bmp.into());
        let ok = BitBlt(mem, 0, 0, r.w, r.h, Some(screen), r.x, r.y, SRCCOPY | CAPTUREBLT).is_ok();
        SelectObject(mem, old);
        let mut bi = dib_header(img.w, img.h);
        let rows = GetDIBits(mem, bmp, 0, img.h as u32, Some(img.px.as_mut_ptr().cast()), &mut bi, DIB_RGB_COLORS);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        if !ok || rows == 0 {
            return None;
        }
    }
    img.px.iter_mut().for_each(|p| *p |= 0xff00_0000);
    Some(img)
}

/// Đưa ảnh vào clipboard; thử lại vài lần vì app khác có thể đang giữ clipboard.
pub fn copy_image(owner: HWND, img: &Image) -> Result<()> {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;
    use windows::Win32::System::Ole::CF_DIB;
    let head = size_of::<BITMAPINFOHEADER>();
    unsafe {
        let mem = GlobalAlloc(GMEM_MOVEABLE, head + img.px.len() * 4)?;
        let p = GlobalLock(mem).cast::<u8>();
        let mut bi = dib_header(img.w, img.h).bmiHeader;
        bi.biHeight = img.h as i32; // clipboard: nhiều app chỉ hiểu ảnh từ dưới lên
        std::ptr::copy_nonoverlapping((&raw const bi).cast::<u8>(), p, head);
        for (i, row) in img.px.chunks(img.w).rev().enumerate() {
            std::ptr::copy_nonoverlapping(row.as_ptr().cast::<u8>(), p.add(head + i * img.w * 4), img.w * 4);
        }
        let _ = GlobalUnlock(mem);
        open_clipboard(owner)?;
        let r = EmptyClipboard().and_then(|()| SetClipboardData(CF_DIB.0 as u32, Some(HANDLE(mem.0)))).map(|_| ());
        let _ = CloseClipboard();
        r
    }
}

pub fn copy_text(owner: HWND, s: &str) -> Result<()> {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;
    let w = crate::Wide::new(s);
    unsafe {
        let mem = GlobalAlloc(GMEM_MOVEABLE, w.slice().len() * 2)?;
        std::ptr::copy_nonoverlapping(w.slice().as_ptr(), GlobalLock(mem).cast(), w.slice().len());
        let _ = GlobalUnlock(mem);
        open_clipboard(owner)?;
        let r = EmptyClipboard().and_then(|()| SetClipboardData(13, Some(HANDLE(mem.0)))).map(|_| ());
        let _ = CloseClipboard();
        r
    }
}

unsafe fn open_clipboard(owner: HWND) -> Result<()> {
    let mut last = Ok(());
    for _ in 0..5 {
        last = unsafe { windows::Win32::System::DataExchange::OpenClipboard((!owner.is_invalid()).then_some(owner)) };
        if last.is_ok() {
            return last;
        }
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
    last
}

/// Đóng nhẹ như bấm X: gửi yêu cầu đóng tới mọi cửa sổ chính của các tiến trình.
pub fn close_windows(pids: &[u32]) {
    each_window(|h| {
        let main = unsafe { IsWindowVisible(h).as_bool() && GetWindow(h, GW_OWNER).unwrap_or_default().is_invalid() };
        if main && pids.contains(&pid_of(h)) {
            let _ = unsafe { PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
        true
    });
}
