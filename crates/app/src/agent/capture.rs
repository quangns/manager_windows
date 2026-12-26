//! Chụp màn hình kiểu Lightshot: màn hình được "đóng băng" đúng kích thước thật.
//! Chưa có vùng chọn: rê chuột thấy khung cửa sổ, bấm để lấy cả cửa sổ, kéo để khoanh vùng tự do.
//! Đã có vùng chọn: kéo cạnh/góc để đổi kích thước, kéo bên trong để di chuyển, kéo bên ngoài để khoanh lại;
//! thanh công cụ dọc (vẽ) và ngang (sao chép, lưu…) bám theo vùng chọn.
use super::canvas::{self, Canvas, Face, Shape};
use super::window::{self, Handler};
use super::{Agent, toast};
use mw_core::i18n::{f, t};
use mw_core::log;
use mw_core::tools::{Rect, parse_rgb, place_bottom_bar, place_side_bar, zone};
use mw_win::desktop::{self, Image, Px};
use mw_win::{files, sys};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT, UpdateWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    /// Khoanh vùng hoặc bấm chọn cửa sổ trên ảnh đóng băng.
    Region,
    /// Cửa sổ đang dùng.
    Window,
    /// Mọi màn hình.
    Full,
}

thread_local!(static BUSY: Cell<bool> = const { Cell::new(false) });

/// Đỏ, cam, vàng, xanh lá, xanh dương, tím, đen, trắng.
const PALETTE: [&str; 8] = ["#E53935", "#FB8C00", "#FDD835", "#43A047", "#1E88E5", "#8E24AA", "#000000", "#FFFFFF"];
const BAR: u32 = 0xF01F_1F23;
const HOVER: u32 = 0x40FF_FFFF;
const ACTIVE: u32 = 0xFF0F_766E;
const FRAME: u32 = 0xFF14_B8A6;
const WHITE: u32 = 0xFFFF_FFFF;

pub fn start(agent: &Arc<Agent>, mut mode: Mode, own_window: u32) {
    if BUSY.get() {
        return;
    }
    // Bấm từ chính app thì cửa sổ đang dùng là app: chuyển sang khoanh vùng.
    let target = desktop::foreground().filter(|h| ![std::process::id(), own_window].contains(&desktop::pid_of(*h)));
    if mode == Mode::Window && target.is_none() {
        mode = Mode::Region;
    }
    let screen = desktop::virtual_screen();
    let edit = agent.host.config().tools.capture.open_editor;
    let windows: Vec<Px> = if mode == Mode::Region || edit { desktop::windows(false).into_iter().map(|w| w.bounds).collect() } else { vec![] };
    let Some(shot) = desktop::capture(screen) else {
        return log::error("capture", "không chụp được màn hình");
    };
    let area = target.map(desktop::bounds).filter(|_| mode == Mode::Window);
    if mode != Mode::Region && !edit {
        let img = match area {
            Some(r) => shot.crop(r.x - screen.x, r.y - screen.y, r.w, r.h),
            None => Some(shot),
        };
        if let Some(img) = img {
            deliver(agent, &img);
        }
        return;
    }
    let windows = windows.into_iter().map(|r| rect(r, screen)).collect();
    let initial = match mode {
        Mode::Region => None,
        Mode::Window => area.map(|r| rect(r, screen)),
        Mode::Full => Some(Rect::new(0.0, 0.0, screen.w as f64, screen.h as f64)),
    };
    if let Err(e) = Editor::open(agent, &shot, screen, windows, initial, !edit) {
        log::error("capture", &e);
        toast::show(&f("Error_Generic", &[("error", &e)]), super::shell::is_dark(&agent.host.config().theme));
    }
}

fn rect(r: Px, screen: Px) -> Rect {
    Rect::new((r.x - screen.x) as f64, (r.y - screen.y) as f64, r.w as f64, r.h as f64)
}

/// Vùng pixel nguyên bao trọn hình chữ nhật.
fn outer(r: Rect) -> Px {
    let (x, y) = (r.x.floor(), r.y.floor());
    Px { x: x as i32, y: y as i32, w: (r.right().ceil() - x) as i32, h: (r.bottom().ceil() - y) as i32 }
}

fn union(a: Rect, b: Rect) -> Rect {
    if a.is_empty() {
        return b;
    }
    if b.is_empty() {
        return a;
    }
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    Rect::new(x, y, a.right().max(b.right()) - x, a.bottom().max(b.bottom()) - y)
}

fn grow(r: Rect, by: f64) -> Rect {
    if r.is_empty() { r } else { Rect::new(r.x - by, r.y - by, r.w + by * 2.0, r.h + by * 2.0) }
}

// ---------------- Xuất ảnh ----------------

fn file_name() -> String {
    chrono::Local::now().format("Screenshot %Y-%m-%d %H%M%S.png").to_string()
}

/// Trả đường dẫn đã lưu (thêm (2), (3)… nếu trùng tên).
fn save(img: &Image, path: &Path) -> Result<PathBuf, String> {
    let dir = path.parent().unwrap_or(Path::new(""));
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let (stem, ext) = (path.file_stem().unwrap_or_default().to_string_lossy(), path.extension().unwrap_or_default().to_string_lossy());
    let mut to = path.to_path_buf();
    for i in 2.. {
        if !to.exists() {
            break;
        }
        to = dir.join(format!("{stem} ({i}).{ext}"));
    }
    canvas::save(img, &to)?;
    Ok(to)
}

/// Chế độ nhanh: sao chép/lưu theo tuỳ chọn rồi báo.
fn deliver(agent: &Agent, img: &Image) {
    let cfg = agent.host.config();
    let o = &cfg.tools.capture;
    let mut parts = vec![];
    if o.copy_to_clipboard && desktop::copy_image(agent.shell.hwnd(), img).is_ok() {
        parts.push(t("Cap_Copied"));
    }
    if o.auto_save || !o.copy_to_clipboard {
        parts.push(match save(img, &crate::host::capture_folder(o).join(file_name())) {
            Ok(p) => f("Cap_Saved", &[("path", &p.display())]),
            Err(e) => f("Error_Generic", &[("error", &e)]),
        });
    }
    toast::show(&parts.join(" "), super::shell::is_dark(&cfg.theme));
}

// ---------------- Nét chú thích ----------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Tool {
    Rect,
    Ellipse,
    Arrow,
    Pen,
    Highlight,
    Redact,
    Number,
}

const TOOLS: [(Tool, &str); 7] = [
    (Tool::Rect, "Cap_ToolRect"),
    (Tool::Ellipse, "Cap_ToolEllipse"),
    (Tool::Arrow, "Cap_ToolArrow"),
    (Tool::Pen, "Cap_ToolPen"),
    (Tool::Highlight, "Cap_ToolHighlight"),
    (Tool::Redact, "Cap_ToolRedact"),
    (Tool::Number, "Cap_ToolNumber"),
];

/// Toạ độ là pixel của ảnh.
#[derive(Clone)]
struct Mark {
    tool: Tool,
    points: Vec<(f64, f64)>,
    color: u32,
    width: f64,
    /// Mức phóng to của màn hình: số thứ tự nhìn như nhau ở mọi DPI.
    scale: f64,
    number: u32,
}

impl Mark {
    fn first(&self) -> (f64, f64) {
        self.points[0]
    }
    fn last(&self) -> (f64, f64) {
        self.points[self.points.len() - 1]
    }
    fn area(&self) -> Rect {
        let ((x1, y1), (x2, y2)) = (self.first(), self.last());
        Rect::from_corners(x1, y1, x2, y2)
    }

    fn draw(&self, c: &Canvas) {
        match self.tool {
            Tool::Rect => c.stroke(Shape::Round(self.area(), self.width), self.color, self.width),
            Tool::Ellipse => c.stroke(Shape::Ellipse(self.area()), self.color, self.width),
            Tool::Pen => c.stroke(Shape::Lines(&self.points), self.color, self.width),
            Tool::Highlight => c.fill(Shape::Rect(self.area()), self.color & 0xff_ffff | 0x6600_0000),
            Tool::Redact => c.fill(Shape::Rect(self.area()), self.color),
            Tool::Arrow => {
                let ((x1, y1), (x2, y2)) = (self.first(), self.last());
                let len = (x2 - x1).hypot(y2 - y1);
                if len < 1.0 {
                    return;
                }
                let (vx, vy) = ((x2 - x1) / len, (y2 - y1) / len);
                let head = (self.width * 4.0).max(12.0);
                let (bx, by) = (x2 - vx * head, y2 - vy * head);
                c.stroke(Shape::Lines(&[(x1, y1), (bx + vx, by + vy)]), self.color, self.width);
                c.fill(Shape::Polygon(&[(x2, y2), (bx - vy * head * 0.5, by + vx * head * 0.5), (bx + vy * head * 0.5, by - vx * head * 0.5)]), self.color);
            }
            Tool::Number => {
                let (x, y) = self.first();
                let r = 9.0 * self.scale + self.width * 1.5;
                let circle = Rect::new(x - r, y - r, r * 2.0, r * 2.0);
                c.fill(Shape::Ellipse(circle), self.color);
                c.stroke(Shape::Ellipse(circle), WHITE, 2.0 * self.scale);
                // Chữ đen trên màu sáng (vàng, trắng), chữ trắng trên màu đậm.
                let ch = |s: u32| (self.color >> s & 0xff) as f64;
                let light = 0.299 * ch(16) + 0.587 * ch(8) + 0.114 * ch(0) > 160.0;
                let s = self.number.to_string();
                let (w, h) = c.measure(Face::Bold, r * 1.15, &s, 1e5);
                c.text(Face::Bold, r * 1.15, &s, (x - w / 2.0, y - h / 2.0), 1e5, if light { 0xff00_0000 } else { WHITE });
            }
        }
    }
}

// ---------------- Thanh công cụ ----------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Tool(Tool),
    Color(usize),
    Thickness(i32),
    Undo,
    Save,
    SaveAs,
    Copy,
    Close,
}

struct Chip {
    r: Rect,
    action: Action,
    tip: String,
}

/// Vị trí mọi thứ vẽ đè lên ảnh, tính lại mỗi lần vùng chọn đổi.
#[derive(Default)]
struct Layout {
    shown: Rect,
    label: Rect,
    label_text: String,
    hint: Rect,
    side: Rect,
    bottom: Rect,
    chips: Vec<Chip>,
}

impl Layout {
    fn chip(&self, x: f64, y: f64) -> Option<&Chip> {
        self.chips.iter().find(|c| c.r.contains(x, y))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    None,
    Create,
    Move,
    Resize(u8),
    Stroke,
    /// Đang bấm trên thanh công cụ.
    Bar,
}

struct State {
    shot: Canvas,
    dim: Canvas,
    back: Canvas,
    windows: Vec<Rect>,
    sel: Rect,
    hover: Rect,
    editing: bool,
    tool: Option<Tool>,
    drag: Drag,
    from: (f64, f64),
    orig: Rect,
    marks: Vec<Mark>,
    stroke: Option<Mark>,
    color: usize,
    custom: u32,
    thickness: i32,
    status: String,
    layout: Layout,
    /// Nút đang rê chuột.
    over: Option<Action>,
    painted: Rect,
}

struct Editor {
    agent: Arc<Agent>,
    screen: Px,
    scale: f64,
    quick: bool,
    hwnd: Cell<HWND>,
    s: RefCell<State>,
}

impl Editor {
    fn open(agent: &Arc<Agent>, shot: &Image, screen: Px, windows: Vec<Rect>, initial: Option<Rect>, quick: bool) -> Result<(), String> {
        let canvas = || Canvas::from_image(shot).ok_or("không đủ bộ nhớ");
        let (shot_c, mut dim, back) = (canvas()?, canvas()?, canvas()?);
        dim.darken();
        let o = agent.host.config().tools.capture.clone();
        let color = PALETTE.iter().position(|c| parse_rgb(c) == parse_rgb(&o.color));
        let p = desktop::cursor();
        let all = Rect::new(0.0, 0.0, screen.w as f64, screen.h as f64);
        let sel = initial.map(|r| r.intersect(&all)).filter(|r| !quick && !r.is_empty());
        let state = State {
            shot: shot_c,
            dim,
            back,
            windows,
            sel: sel.unwrap_or_default(),
            hover: Rect::default(),
            editing: sel.is_some(),
            tool: None,
            drag: Drag::None,
            from: (0.0, 0.0),
            orig: Rect::default(),
            marks: vec![],
            stroke: None,
            color: color.unwrap_or(usize::MAX),
            custom: parse_rgb(&o.color).unwrap_or(0xE53935),
            thickness: o.thickness.clamp(1, 3),
            status: String::new(),
            layout: Layout::default(),
            over: None,
            painted: all,
        };
        let e = Rc::new(Editor { agent: agent.clone(), screen, scale: window::scale_at(p.x, p.y), quick, hwnd: Default::default(), s: RefCell::new(state) });
        let h = window::create("Manager Windows – capture", WS_EX_TOPMOST | WS_EX_TOOLWINDOW, screen, e.clone()).map_err(|e| e.message())?;
        BUSY.set(true);
        e.hwnd.set(h);
        {
            let mut s = e.s.borrow_mut();
            if !s.editing {
                s.hover = e.window_under((p.x - screen.x) as f64, (p.y - screen.y) as f64, &s.windows);
            }
        }
        e.refresh();
        unsafe {
            let _ = ShowWindow(h, SW_SHOW);
            let _ = SetWindowPos(h, Some(HWND_TOPMOST), screen.x, screen.y, screen.w, screen.h, SET_WINDOW_POS_FLAGS(0));
            let _ = SetForegroundWindow(h);
            let _ = SetFocus(Some(h));
            let _ = UpdateWindow(h);
        }
        log::info("capture", format!("màn hình {}x{} @({},{}), phóng to {:.2}", screen.w, screen.h, screen.x, screen.y, e.scale));
        Ok(())
    }

    fn all(&self) -> Rect {
        Rect::new(0.0, 0.0, self.screen.w as f64, self.screen.h as f64)
    }

    fn window_under(&self, x: f64, y: f64, windows: &[Rect]) -> Rect {
        windows.iter().find(|w| w.contains(x, y)).map(|w| w.intersect(&self.all())).unwrap_or_default()
    }

    fn layout(&self, s: &State) -> Layout {
        let k = self.scale;
        let all = self.all();
        let creating = s.drag == Drag::Create;
        let mut l = Layout { shown: if s.editing || creating { s.sel } else { s.hover }, ..Default::default() };
        if !s.editing && !creating {
            let (w, h) = s.back.measure(Face::Ui, 13.0 * k, &t("Cap_SelectHint"), 1e5);
            l.hint = Rect::new(24.0 * k, 24.0 * k, w + 28.0 * k, h + 16.0 * k);
        }
        if l.shown.is_empty() {
            return l;
        }
        let d = l.shown;
        l.label_text = if s.status.is_empty() { format!("{:.0} × {:.0}", d.w, d.h) } else { s.status.clone() };
        let (w, h) = s.back.measure(Face::Ui, 12.0 * k, &l.label_text, 1e5);
        let (w, h) = (w + 16.0 * k, h + 6.0 * k);
        l.label = Rect::new(d.x.min(all.w - w).max(0.0), if d.y >= h + 4.0 * k { d.y - h - 4.0 * k } else { d.y + 4.0 * k }, w, h);
        if !s.editing || matches!(s.drag, Drag::Create | Drag::Move | Drag::Resize(_)) {
            return l;
        }
        // Thanh dọc: 7 công cụ, 8 màu xếp 2 cột, 3 độ dày. Thanh ngang: thao tác. Tính theo đơn vị 1/96 inch rồi nhân lên.
        let to = |r: Rect| Rect::new(r.x / k, r.y / k, r.w / k, r.h / k);
        let (sel, screen) = (to(d), to(all));
        let (side_w, side_h) = (52.0, 6.0 + 7.0 * 34.0 + 9.0 + 4.0 * 24.0 + 9.0 + 3.0 * 30.0);
        let (sx, sy) = place_side_bar(&sel, side_w, side_h, &screen);
        let (bottom_w, bottom_h) = (6.0 + 5.0 * 34.0 + 18.0, 40.0);
        let (mut bx, by) = place_bottom_bar(&sel, bottom_w, bottom_h, &screen);
        // Thanh dọc nằm trong mép phải thì thanh ngang lùi sang trái để không đè lên nhau.
        if sx < sel.right() && by < sy + side_h && by + bottom_h > sy && bx + bottom_w > sx {
            bx = (sx - 6.0 - bottom_w).max(0.0);
        }
        let mut add = |x: f64, y: f64, size: f64, action, tip| l.chips.push(Chip { r: Rect::new(x * k, y * k, size * k, size * k), action, tip });
        let mut y = sy + 4.0;
        for (i, (tool, key)) in TOOLS.iter().enumerate() {
            add(sx + (side_w - 32.0) / 2.0, y, 32.0, Action::Tool(*tool), format!("{} ({})", t(key), i + 1));
            y += 34.0;
        }
        y += 9.0;
        for (i, hex) in PALETTE.iter().enumerate() {
            add(sx + side_w / 2.0 - 23.0 + (i % 2) as f64 * 24.0, y + (i / 2) as f64 * 24.0, 22.0, Action::Color(i), hex.to_string());
        }
        y += 4.0 * 24.0 + 9.0;
        for (i, key) in ["Cap_Thin", "Cap_Medium", "Cap_Thick"].iter().enumerate() {
            add(sx + (side_w - 28.0) / 2.0, y, 28.0, Action::Thickness(i as i32 + 1), t(key));
            y += 30.0;
        }
        let mut x = bx + 4.0;
        for (action, key, hot, gap) in [
            (Action::Undo, "Cap_Undo", "Ctrl+Z", 9.0),
            (Action::Save, "Cap_Save", "Ctrl+S", 0.0),
            (Action::SaveAs, "Cap_SaveAs", "Ctrl+Shift+S", 0.0),
            (Action::Copy, "Cap_Copy", "Ctrl+C / Enter", 9.0),
            (Action::Close, "Cap_Close", "Esc", 0.0),
        ] {
            add(x, by + 4.0, 32.0, action, format!("{} ({hot})", t(key)));
            x += 34.0 + gap;
        }
        l.side = Rect::new(sx * k, sy * k, side_w * k, side_h * k);
        l.bottom = Rect::new(bx * k, by * k, bottom_w * k, bottom_h * k);
        l
    }

    /// Vùng màn hình mà lớp phủ hiện tại chiếm.
    fn extent(&self, s: &State) -> Rect {
        let l = &s.layout;
        let mut r = [l.label, l.hint, l.side, l.bottom].into_iter().fold(grow(l.shown, 6.0 * self.scale), union);
        if let Some(c) = l.chips.iter().find(|c| Some(c.action) == s.over) {
            r = union(r, self.tip(s, c).0);
        }
        r
    }

    fn tip(&self, s: &State, c: &Chip) -> (Rect, (f64, f64)) {
        let k = self.scale;
        let (w, h) = s.back.measure(Face::Ui, 12.0 * k, &c.tip, 1e5);
        let (w, h) = (w + 16.0 * k, h + 8.0 * k);
        let side = matches!(c.action, Action::Tool(_) | Action::Color(_) | Action::Thickness(_));
        let (mut x, mut y) = if side { (s.layout.side.x - w - 6.0 * k, c.r.y + (c.r.h - h) / 2.0) } else { (c.r.x + (c.r.w - w) / 2.0, s.layout.bottom.bottom() + 6.0 * k) };
        if x < 0.0 && side {
            x = s.layout.side.right() + 6.0 * k;
        }
        if y + h > self.screen.h as f64 {
            y = s.layout.bottom.y - h - 6.0 * k;
        }
        x = x.min(self.screen.w as f64 - w).max(0.0);
        (Rect::new(x, y, w, h), (x + 8.0 * k, y + 4.0 * k))
    }

    /// Tính lại bố cục và chỉ vẽ lại phần màn hình có thay đổi.
    fn refresh(&self) {
        let mut s = self.s.borrow_mut();
        s.layout = self.layout(&s);
        let now = self.extent(&s);
        let dirty = union(s.painted, now).intersect(&self.all());
        s.painted = now;
        self.paint(&s, outer(dirty));
        drop(s);
        let r = outer(dirty);
        let r = RECT { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h };
        unsafe { _ = InvalidateRect(Some(self.hwnd.get()), Some(&r), false) };
    }

    fn paint(&self, s: &State, dirty: Px) {
        if dirty.is_empty() {
            return;
        }
        let k = self.scale;
        let State { shot, dim, back, layout: l, marks, stroke, .. } = s;
        back.copy(dim, dirty);
        let shown = outer(l.shown);
        if !shown.is_empty() {
            back.copy(shot, shown);
        }
        back.clip(Some(dirty));
        marks.iter().chain(stroke.iter()).for_each(|m| m.draw(back));
        if !l.shown.is_empty() {
            let r = grow(l.shown, 0.5);
            back.stroke(Shape::Rect(r), FRAME, k.max(1.0));
            if s.editing {
                let (xs, ys) = ([r.x, r.x + r.w / 2.0, r.right()], [r.y, r.y + r.h / 2.0, r.bottom()]);
                for (i, j) in [(0, 0), (1, 0), (2, 0), (0, 1), (2, 1), (0, 2), (1, 2), (2, 2)] {
                    let h = Rect::new(xs[i] - 3.5 * k, ys[j] - 3.5 * k, 7.0 * k, 7.0 * k);
                    back.fill(Shape::Rect(h), WHITE);
                    back.stroke(Shape::Rect(h), FRAME, k.max(1.0));
                }
            }
            back.fill(Shape::Round(l.label, 4.0 * k), BAR);
            back.text(Face::Ui, 12.0 * k, &l.label_text, (l.label.x + 8.0 * k, l.label.y + 3.0 * k), 1e5, WHITE);
        }
        if !l.hint.is_empty() {
            back.fill(Shape::Round(l.hint, 6.0 * k), BAR);
            back.text(Face::Ui, 13.0 * k, &t("Cap_SelectHint"), (l.hint.x + 14.0 * k, l.hint.y + 8.0 * k), 1e5, WHITE);
        }
        for bar in [l.side, l.bottom].iter().filter(|b| !b.is_empty()) {
            back.fill(Shape::Round(*bar, 8.0 * k), BAR);
        }
        for c in &l.chips {
            let active = match c.action {
                Action::Tool(x) => s.tool == Some(x),
                Action::Color(i) => s.color == i,
                Action::Thickness(n) => s.thickness == n,
                _ => false,
            };
            if active || s.over == Some(c.action) {
                back.fill(Shape::Round(c.r, 6.0 * k), if active { ACTIVE } else { HOVER });
            }
            icon(back, c, k);
        }
        if let Some(c) = l.chips.iter().find(|c| Some(c.action) == s.over) {
            let (r, at) = self.tip(s, c);
            s.back.fill(Shape::Round(r, 4.0 * k), BAR | 0xff00_0000);
            s.back.text(Face::Ui, 12.0 * k, &c.tip, at, 1e5, WHITE);
        }
        s.back.clip(None);
    }

    // ---------------- Chuột ----------------

    fn down(&self, x: f64, y: f64) {
        {
            let mut s = self.s.borrow_mut();
            s.status.clear();
            (s.from, s.orig) = ((x, y), s.sel);
            s.drag = if s.layout.chip(x, y).is_some() || s.layout.side.contains(x, y) || s.layout.bottom.contains(x, y) {
                Drag::Bar
            } else if !s.editing {
                Drag::Create
            } else {
                match (s.sel.hit(x, y, 6.0 * self.scale), s.tool) {
                    (zone::OUTSIDE, _) => Drag::Create, // kéo ra ngoài: khoanh lại (nét đã vẽ vẫn giữ)
                    (zone::INSIDE, None) => Drag::Move,
                    (zone::INSIDE, Some(tool)) => {
                        let p = self.inside(&s, x, y);
                        let color = 0xff00_0000 | PALETTE.get(s.color).and_then(|c| parse_rgb(c)).unwrap_or(s.custom);
                        let number = s.marks.iter().filter(|m| m.tool == Tool::Number).map(|m| m.number).max().unwrap_or(0) + 1;
                        let m = Mark { tool, points: vec![p, p], color, width: s.thickness as f64 * 2.0 * self.scale, scale: self.scale, number };
                        if tool == Tool::Number {
                            s.marks.push(m);
                            Drag::None
                        } else {
                            s.stroke = Some(m);
                            Drag::Stroke
                        }
                    }
                    (z, _) => Drag::Resize(z),
                }
            };
        }
        unsafe { SetCapture(self.hwnd.get()) };
        self.refresh();
    }

    /// Nét vẽ bị giới hạn trong vùng chọn.
    fn inside(&self, s: &State, x: f64, y: f64) -> (f64, f64) {
        (x.min(s.sel.right()).max(s.sel.x), y.min(s.sel.bottom()).max(s.sel.y))
    }

    fn moved(&self, x: f64, y: f64) {
        let all = self.all();
        {
            let mut s = self.s.borrow_mut();
            let (fx, fy) = s.from;
            match s.drag {
                Drag::Create => s.sel = Rect::from_corners(fx, fy, x.clamp(0.0, all.w), y.clamp(0.0, all.h)),
                Drag::Move => s.sel = s.orig.shift(x - fx, y - fy, &all),
                Drag::Resize(z) => s.sel = s.orig.resize(z, x, y, &all),
                Drag::Stroke => {
                    let p = self.inside(&s, x, y);
                    let p = if shift() { self.snapped(&s, p) } else { p };
                    let min = self.scale;
                    if let Some(m) = &mut s.stroke {
                        let last = m.last();
                        if m.tool != Tool::Pen {
                            m.points[1] = p;
                        } else if (p.0 - last.0).hypot(p.1 - last.1) >= min {
                            m.points.push(p);
                        }
                    }
                }
                Drag::Bar => return,
                Drag::None => {
                    let over = s.layout.chip(x, y).map(|c| c.action);
                    let hover = if s.editing { Rect::default() } else { self.window_under(x, y, &s.windows) };
                    if (over, hover) == (s.over, s.hover) {
                        return;
                    }
                    (s.over, s.hover) = (over, hover);
                }
            }
        }
        self.refresh();
    }

    /// Giữ Shift: hình vuông/tròn đều, mũi tên thẳng theo bội số 45°.
    fn snapped(&self, s: &State, p: (f64, f64)) -> (f64, f64) {
        let (fx, fy) = s.from;
        let (dx, dy) = (p.0 - fx, p.1 - fy);
        let (x, y) = match s.stroke.as_ref().map(|m| m.tool) {
            Some(Tool::Rect | Tool::Ellipse | Tool::Highlight | Tool::Redact) => {
                let d = dx.abs().max(dy.abs());
                (fx + dx.signum() * d, fy + dy.signum() * d)
            }
            Some(Tool::Arrow) => {
                let step = std::f64::consts::FRAC_PI_4;
                let (a, len) = ((dy.atan2(dx) / step).round() * step, dx.hypot(dy));
                (fx + a.cos() * len, fy + a.sin() * len)
            }
            _ => return p,
        };
        self.inside(s, x, y)
    }

    fn up(&self, x: f64, y: f64) {
        let mut done = None;
        let mut clicked = None;
        {
            let mut s = self.s.borrow_mut();
            let (fx, fy) = s.from;
            let distance = (x - fx).hypot(y - fy);
            match std::mem::replace(&mut s.drag, Drag::None) {
                Drag::None => return,
                Drag::Bar => clicked = s.layout.chip(x, y).filter(|c| c.r.contains(fx, fy)).map(|c| c.action),
                Drag::Stroke => {
                    if let Some(m) = s.stroke.take()
                        && if m.tool == Tool::Pen { m.points.len() > 2 } else { distance >= 3.0 }
                    {
                        s.marks.push(m);
                    }
                }
                Drag::Create => {
                    // Bấm không kéo khi chưa chọn: lấy cả cửa sổ đang tô khung. Đang chỉnh mà bấm ra ngoài: giữ vùng cũ.
                    if distance < 4.0 * self.scale || s.sel.w < 2.0 || s.sel.h < 2.0 {
                        s.sel = if s.editing { s.orig } else { s.hover };
                    }
                    if s.sel.w < 2.0 || s.sel.h < 2.0 {
                        s.sel = s.orig;
                    } else if self.quick {
                        done = Some(outer(s.sel));
                    } else {
                        s.editing = true;
                    }
                }
                Drag::Move | Drag::Resize(_) => {
                    if s.sel.w < 2.0 || s.sel.h < 2.0 {
                        s.sel = s.orig; // đổi kích thước về 0: trả lại vùng cũ
                    }
                }
            }
        }
        let _ = unsafe { ReleaseCapture() };
        if let Some(r) = done {
            let img = self.s.borrow_mut().shot.export(r);
            self.close();
            if let Some(img) = img {
                deliver(&self.agent, &img);
            }
            return;
        }
        self.refresh();
        if let Some(a) = clicked {
            self.act(a);
        }
    }

    fn cursor(&self) -> windows::core::PCWSTR {
        let p = desktop::cursor();
        let (x, y) = ((p.x - self.screen.x) as f64, (p.y - self.screen.y) as f64);
        let s = self.s.borrow();
        if s.drag == Drag::None && s.layout.chip(x, y).is_some() {
            return IDC_HAND;
        }
        if s.drag == Drag::None && (s.layout.side.contains(x, y) || s.layout.bottom.contains(x, y)) {
            return IDC_ARROW;
        }
        let z = match s.drag {
            Drag::Resize(z) => z,
            Drag::Move => return IDC_SIZEALL,
            Drag::None if s.editing => s.sel.hit(x, y, 6.0 * self.scale),
            _ => return IDC_CROSS,
        };
        use zone::*;
        const NWSE: [u8; 2] = [LEFT | TOP, RIGHT | BOTTOM];
        match z {
            INSIDE => match s.tool {
                None => IDC_SIZEALL,
                Some(Tool::Number) => IDC_HAND,
                Some(_) => IDC_CROSS,
            },
            LEFT | RIGHT => IDC_SIZEWE,
            TOP | BOTTOM => IDC_SIZENS,
            OUTSIDE => IDC_CROSS,
            _ if NWSE.contains(&z) => IDC_SIZENWSE,
            _ => IDC_SIZENESW,
        }
    }

    // ---------------- Bàn phím và lệnh ----------------

    fn key(&self, vk: VIRTUAL_KEY) {
        let ctrl = pressed(VK_CONTROL);
        if vk == VK_ESCAPE {
            return self.close();
        }
        if !self.s.borrow().editing {
            return;
        }
        match vk {
            VK_RETURN => self.act(Action::Copy),
            VK_C if ctrl => self.act(Action::Copy),
            VK_Z if ctrl => self.act(Action::Undo),
            VK_S if ctrl => self.act(if shift() { Action::SaveAs } else { Action::Save }),
            VIRTUAL_KEY(n @ 0x31..=0x37) if !ctrl => self.act(Action::Tool(TOOLS[n as usize - 0x31].0)),
            VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN => {
                // Mũi tên: dời vùng chọn 1 pixel; Shift: nới rộng/thu hẹp cạnh phải/dưới.
                let dx = (vk == VK_RIGHT) as i32 as f64 - (vk == VK_LEFT) as i32 as f64;
                let dy = (vk == VK_DOWN) as i32 as f64 - (vk == VK_UP) as i32 as f64;
                let all = self.all();
                let mut s = self.s.borrow_mut();
                let r = s.sel;
                s.sel = if shift() {
                    r.resize(zone::RIGHT | zone::BOTTOM, (r.right() + dx).max(r.x + 2.0), (r.bottom() + dy).max(r.y + 2.0), &all)
                } else {
                    r.shift(dx, dy, &all)
                };
                drop(s);
                self.refresh();
            }
            _ => {}
        }
    }

    fn act(&self, a: Action) {
        match a {
            Action::Tool(x) => {
                let mut s = self.s.borrow_mut();
                s.tool = (s.tool != Some(x)).then_some(x);
            }
            Action::Color(i) => {
                self.s.borrow_mut().color = i;
                let _ = self.agent.host.update(|c| c.tools.capture.color = PALETTE[i].into());
            }
            Action::Thickness(n) => {
                self.s.borrow_mut().thickness = n;
                let _ = self.agent.host.update(|c| c.tools.capture.thickness = n);
            }
            Action::Undo => _ = self.s.borrow_mut().marks.pop(),
            Action::Close => return self.close(),
            Action::Copy => {
                let Some(img) = self.export() else { return };
                match desktop::copy_image(self.hwnd.get(), &img) {
                    Ok(()) => return self.done(&t("Cap_Copied")),
                    Err(_) => self.s.borrow_mut().status = t("Cap_CopyFailed"),
                }
            }
            Action::Save => {
                let to = crate::host::capture_folder(&self.agent.host.config().tools.capture).join(file_name());
                return self.save_to(&to);
            }
            Action::SaveAs => {
                let dir = crate::host::capture_folder(&self.agent.host.config().tools.capture);
                let kinds = [("PNG (*.png)", "*.png"), ("JPEG (*.jpg)", "*.jpg")];
                if let Some(p) = files::pick_save(self.hwnd.get(), &dir.to_string_lossy(), &file_name(), &kinds) {
                    return self.save_to(Path::new(&p));
                }
            }
        }
        self.refresh();
    }

    /// Ảnh gốc kèm chú thích của vùng chọn, đúng độ phân giải thật.
    fn export(&self) -> Option<Image> {
        let mut s = self.s.borrow_mut();
        let r = Px { x: s.sel.x.round() as i32, y: s.sel.y.round() as i32, w: s.sel.w.round() as i32, h: s.sel.h.round() as i32 };
        let State { shot, back, marks, painted, .. } = &mut *s;
        back.clip(None);
        back.copy(shot, r);
        marks.iter().for_each(|m| m.draw(back));
        *painted = Rect::new(0.0, 0.0, self.screen.w as f64, self.screen.h as f64);
        back.export(r)
    }

    fn save_to(&self, path: &Path) {
        let Some(img) = self.export() else { return };
        match save(&img, path) {
            Ok(p) => {
                // Lưu xong vẫn sao chép theo tuỳ chọn, giống Lightshot: dán được ngay.
                let copied = self.agent.host.config().tools.capture.copy_to_clipboard && desktop::copy_image(self.hwnd.get(), &img).is_ok();
                let mut msg = f("Cap_Saved", &[("path", &p.display())]);
                if copied {
                    msg = format!("{msg} {}", t("Cap_Copied"));
                }
                self.done(&msg);
            }
            Err(e) => {
                self.s.borrow_mut().status = f("Error_Generic", &[("error", &e)]);
                self.refresh();
            }
        }
    }

    fn done(&self, msg: &str) {
        self.close();
        toast::show(msg, super::shell::is_dark(&self.agent.host.config().theme));
    }

    fn close(&self) {
        let _ = unsafe { DestroyWindow(self.hwnd.get()) };
    }
}

fn pressed(k: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(k.0 as i32) < 0 }
}

fn shift() -> bool {
    pressed(VK_SHIFT)
}

impl Handler for Editor {
    fn message(&self, h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        let (x, y) = window::point(l);
        let (x, y) = (x as f64, y as f64);
        match msg {
            WM_PAINT => unsafe {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                if let Ok(s) = self.s.try_borrow() {
                    s.back.blit(dc, ps.rcPaint);
                }
                let _ = EndPaint(h, &ps);
            },
            WM_ERASEBKGND => return Some(LRESULT(1)),
            WM_LBUTTONDOWN => self.down(x, y),
            WM_MOUSEMOVE => self.moved(x, y),
            WM_LBUTTONUP => self.up(x, y),
            WM_RBUTTONUP | WM_DISPLAYCHANGE => self.close(),
            WM_SETCURSOR if l.0 as u16 as u32 == HTCLIENT => unsafe {
                SetCursor(LoadCursorW(None, self.cursor()).ok());
                return Some(LRESULT(1));
            },
            WM_KEYDOWN => self.key(VIRTUAL_KEY(w.0 as u16)),
            // Cửa sổ luôn phủ đúng từng pixel của màn hình, không co giãn theo DPI của từng màn hình.
            WM_DPICHANGED => {}
            WM_DESTROY => {
                BUSY.set(false);
                sys::release_unused_memory();
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

/// Biểu tượng nút trên lưới 16×16, vẽ bằng nét nên không phụ thuộc font biểu tượng của máy.
fn icon(c: &Canvas, chip: &Chip, k: f64) {
    let (ox, oy) = (chip.r.x + (chip.r.w - 16.0 * k) / 2.0, chip.r.y + (chip.r.h - 16.0 * k) / 2.0);
    let p = |x: f64, y: f64| (ox + x * k, oy + y * k);
    let r = |x: f64, y: f64, w: f64, h: f64| Rect::new(ox + x * k, oy + y * k, w * k, h * k);
    let line = |pts: &[(f64, f64)], w: f64| c.stroke(Shape::Lines(&pts.iter().map(|q| p(q.0, q.1)).collect::<Vec<_>>()), WHITE, w * k);
    let dot = |d: f64, color: u32| c.fill(Shape::Ellipse(r(8.0 - d / 2.0, 8.0 - d / 2.0, d, d)), color);
    const PENCIL: [(f64, f64); 6] = [(2.5, 13.5), (3.3, 10.2), (11.0, 2.5), (13.5, 5.0), (5.8, 12.7), (2.5, 13.5)];
    match chip.action {
        Action::Tool(Tool::Rect) => c.stroke(Shape::Round(r(2.0, 3.5, 12.0, 9.0), k), WHITE, 1.4 * k),
        Action::Tool(Tool::Ellipse) => c.stroke(Shape::Ellipse(r(1.5, 3.5, 13.0, 9.0)), WHITE, 1.4 * k),
        Action::Tool(Tool::Arrow) => {
            line(&[(2.5, 13.5), (13.0, 3.0)], 1.4);
            line(&[(6.5, 3.0), (13.0, 3.0), (13.0, 9.5)], 1.4);
        }
        Action::Tool(Tool::Pen) => line(&PENCIL, 1.3),
        Action::Tool(Tool::Highlight) => {
            line(&[(4.5, 9.0), (10.5, 3.0)], 4.0);
            c.fill(Shape::Rect(r(1.5, 13.0, 13.0, 2.0)), 0xfffd_d835);
        }
        Action::Tool(Tool::Redact) => c.fill(Shape::Round(r(1.5, 5.0, 13.0, 6.0), k), WHITE),
        Action::Tool(Tool::Number) => {
            c.stroke(Shape::Ellipse(r(1.5, 1.5, 13.0, 13.0)), WHITE, 1.3 * k);
            line(&[(6.6, 6.2), (8.4, 4.8), (8.4, 11.2)], 1.4);
        }
        Action::Color(i) => {
            dot(14.0, 0xff00_0000 | parse_rgb(PALETTE[i]).unwrap_or(0));
            c.stroke(Shape::Ellipse(r(1.0, 1.0, 14.0, 14.0)), 0xff80_8080, k);
        }
        Action::Thickness(n) => dot(2.0 + n as f64 * 3.0, WHITE),
        Action::Undo => {
            line(&[(6.0, 2.5), (2.5, 6.0), (6.0, 9.5)], 1.4);
            line(&[(2.5, 6.0), (9.5, 6.0), (11.8, 6.8), (13.2, 8.7), (13.2, 10.8), (11.8, 12.7), (9.5, 13.5), (6.0, 13.5)], 1.4);
        }
        Action::Save | Action::SaveAs => {
            line(&[(2.0, 2.5), (11.0, 2.5), (13.5, 5.0), (13.5, 13.5), (2.0, 13.5), (2.0, 2.5)], 1.3);
            line(&[(5.0, 2.5), (5.0, 5.8), (10.0, 5.8), (10.0, 2.5)], 1.3);
            if chip.action == Action::Save {
                line(&[(4.8, 13.5), (4.8, 9.0), (10.8, 9.0), (10.8, 13.5)], 1.3);
            } else {
                [4.6, 7.8, 11.0].iter().for_each(|x| c.fill(Shape::Ellipse(r(x - 0.9, 9.3, 1.8, 1.8)), WHITE));
            }
        }
        Action::Copy => {
            c.stroke(Shape::Round(r(5.0, 5.0, 9.0, 9.0), 1.5 * k), WHITE, 1.3 * k);
            line(&[(3.0, 11.0), (2.0, 10.0), (2.0, 3.0), (3.0, 2.0), (10.0, 2.0), (11.0, 3.0)], 1.3);
        }
        Action::Close => {
            line(&[(3.5, 3.5), (12.5, 12.5)], 1.5);
            line(&[(12.5, 3.5), (3.5, 12.5)], 1.5);
        }
    }
}
