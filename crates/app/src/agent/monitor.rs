//! Mini monitor luôn nằm trên cùng: CPU / GPU / RAM / ổ đĩa. Kéo để di chuyển (khi chưa khoá), chuột phải mở menu.
use super::canvas::{Canvas, Face, Shape};
use super::shell::{Shell, Task};
use super::window::{self, Handler};
use super::{Agent, title};
use mw_core::health::Lv;
use mw_core::i18n::t;
use mw_core::thermal;
use mw_core::tools::{OverlayOptions, Rect, overlay_colors};
use mw_win::desktop::{self, Px};
use mw_win::{Wide, meters, sys};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

#[derive(Clone, Default)]
pub struct Values {
    ready: bool,
    cpu: f64,
    gpu: Option<f64>,
    ram: f64,
    used: i64,
    disk: f64,
    cpu_temp: Option<f64>,
    gpu_temp: Option<f64>,
}

/// Đo trên luồng nhịp, mỗi giây một lần, chỉ khi đang hiện.
#[derive(Default)]
pub struct Meters(Option<(meters::CpuMeter, meters::GpuMeter, meters::DiskMeter)>);

impl Meters {
    pub fn any(&self) -> bool {
        self.0.is_some()
    }

    pub fn sample(&mut self, a: &Agent) {
        let ready = self.0.is_some();
        let (cpu, gpu, disk) = self.0.get_or_insert_default();
        let o = &a.host.config().tools.overlay;
        let mem = sys::memory();
        let mut v = Values { ready, cpu: cpu.sample(), ram: mem.used_percent(), used: mem.total - mem.free, ..Default::default() };
        if o.gpu {
            v.gpu = gpu.sample().0;
        }
        if o.disk {
            v.disk = disk.sample().busy;
        }
        if o.temps && (o.cpu || o.gpu) {
            // Chỉ hiện nhiệt độ CPU từ cảm biến thật; số ACPI gần đúng dễ gây hiểu nhầm trên ô nhỏ.
            let s = a.thermal.read(1800, false).snapshot;
            v.gpu_temp = s.gpu_max();
            v.cpu_temp = s.cpu_c.filter(|_| s.cpu_source.as_deref() == Some("sensor"));
        }
        if let Some(slot) = &mut *a.overlay.lock().unwrap() {
            *slot = v;
        }
        a.shell.post(Task::OverlayTick);
    }
}

struct Cell_ {
    label: &'static str,
    text: String,
    level: u8,
}

pub struct Monitor {
    agent: Arc<Agent>,
    hwnd: Cell<HWND>,
    canvas: RefCell<Option<Canvas>>,
    scale: Cell<f64>,
    ticks: Cell<u32>,
    /// Chưa từng kéo đi: bám góc trên bên phải, số dài ra thì nở sang trái.
    corner: Cell<Option<(i32, i32)>>,
}

impl Monitor {
    pub fn open(agent: &Arc<Agent>) -> windows::core::Result<Rc<Monitor>> {
        let m = Rc::new(Monitor { agent: agent.clone(), hwnd: Default::default(), canvas: Default::default(), scale: Cell::new(1.0), ticks: Cell::new(0), corner: Default::default() });
        let o = agent.host.config().tools.overlay.clone();
        let h = window::create(&format!("{} – mini monitor", title()), window::overlay_style(o.click_through), Px { x: 0, y: 0, w: 1, h: 1 }, m.clone())?;
        m.hwnd.set(h);
        m.place(&o);
        unsafe { _ = ShowWindow(h, SW_SHOWNOACTIVATE) };
        Ok(m)
    }

    /// Đặt vào vị trí đã lưu (đơn vị 1/96 inch của màn hình chính); nằm ngoài màn hình (đã rút màn phụ) thì về góc trên phải.
    fn place(&self, o: &OverlayOptions) {
        let s = window::primary_scale();
        let saved = o.left.zip(o.top).map(|(l, t)| ((l * s).round() as i32, (t * s).round() as i32));
        let screen = desktop::virtual_screen();
        let inside = saved.filter(|(x, y)| *x >= screen.x && *x <= screen.x + screen.w - 20 && *y >= screen.y && *y <= screen.y + screen.h - 20);
        let (_, work) = desktop::monitor_at(0, 0);
        self.scale.set(inside.map_or(s, |(x, y)| window::scale_at(x, y)));
        self.corner.set(inside.is_none().then(|| (work.x + work.w - (16.0 * s) as i32, work.y + (8.0 * s) as i32)));
        self.draw(o, inside);
    }

    /// Tuỳ chọn vừa đổi: vẽ lại. `moved`: đặt lại vị trí theo cấu hình.
    pub fn refresh(&self, moved: bool) {
        let o = self.agent.host.config().tools.overlay.clone();
        unsafe { SetWindowLongPtrW(self.hwnd.get(), GWL_EXSTYLE, window::overlay_style(o.click_through).0 as isize) };
        if moved { self.place(&o) } else { self.draw(&o, None) }
    }

    pub fn tick(&self) {
        self.draw(&self.agent.host.config().tools.overlay, None);
        // App toàn màn hình hoặc cửa sổ khác cũng ghim có thể đè lên: thỉnh thoảng đẩy lại lên trên cùng.
        self.ticks.set(self.ticks.get() + 1);
        if self.ticks.get().is_multiple_of(5) {
            unsafe { _ = SetWindowPos(self.hwnd.get(), Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
        }
    }

    pub fn close(&self) {
        unsafe { _ = DestroyWindow(self.hwnd.get()) };
    }

    fn cells(&self, o: &OverlayOptions) -> Vec<Cell_> {
        let v = self.agent.overlay.lock().unwrap().clone().unwrap_or_default();
        let level = |p: f64, l: Option<Lv>| match l {
            _ if p >= 85.0 => 2,
            Some(Lv::Critical) => 2,
            Some(Lv::Warn) => 1,
            _ => (p >= 60.0) as u8,
        };
        let deg = |t: Option<f64>| t.map(|c| format!(" {c:.0}°")).unwrap_or_default();
        let cell = |label, on: bool, percent: Option<f64>, extra: String, l: Option<Lv>| {
            let text = match percent {
                _ if !v.ready => "…".into(),
                Some(p) => format!("{p:3.0}%{extra}"),
                None => "–".into(),
            };
            on.then(|| Cell_ { label, text, level: level(percent.unwrap_or(0.0), l) })
        };
        [
            cell("CPU", o.cpu, Some(v.cpu), deg(v.cpu_temp), v.cpu_temp.map(thermal::cpu_level)),
            cell("GPU", o.gpu, v.gpu, deg(v.gpu_temp), v.gpu_temp.map(thermal::gpu_level)),
            cell("RAM", o.ram, Some(v.ram), format!(" {:.1}G", v.used as f64 / 1073741824.0), None),
            cell("Disk", o.disk, Some(v.disk), String::new(), None),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    fn draw(&self, o: &OverlayOptions, at: Option<(i32, i32)>) {
        let s = self.scale.get();
        let colors = overlay_colors(o, super::shell::is_dark(&self.agent.host.config().theme));
        let size = s * match o.size.as_str() {
            "small" => 11.0,
            "large" => 16.0,
            _ => 13.0,
        };
        let mut slot = self.canvas.borrow_mut();
        let Some(probe) = slot.take().or_else(|| Canvas::new(1, 1)) else { return };
        let mut cells = self.cells(o);
        if cells.is_empty() {
            cells.push(Cell_ { label: "Manager Windows", text: String::new(), level: 0 });
        }
        // (ô, x, y, bề rộng nhãn)
        let (mut x, mut y, mut w, mut placed) = (8.0 * s, 4.0 * s, 0f64, vec![]);
        let line = probe.measure(Face::Mono, size, "0%", 1e5).1.max(probe.measure(Face::Bold, size * 0.85, "CPU", 1e5).1);
        for c in cells {
            let (label, label_h) = probe.measure(Face::Bold, size * 0.85, c.label, 1e5);
            let (value, value_h) = probe.measure(Face::Mono, size, &c.text, 1e5);
            let cell = label + 5.0 * s + value;
            placed.push((c, x, y, label + 5.0 * s, (line - label_h) / 2.0, (line - value_h) / 2.0));
            w = w.max(x + cell);
            if o.horizontal { x += cell + 12.0 * s } else { y += line + 2.0 * s }
        }
        let h = if o.horizontal { y + line } else { y - 2.0 * s } + 4.0 * s;
        let (w, h) = ((w + 8.0 * s).ceil() as i32, h.ceil() as i32);
        let mut c = if (probe.w, probe.h) == (w, h) { probe } else { Canvas::new(w, h).unwrap_or(probe) };
        c.clear();
        c.fill(Shape::Round(Rect::new(0.0, 0.0, w as f64, h as f64), 6.0 * s), colors.background);
        for (cell, x, y, label, dy, vy) in placed {
            let ink = [colors.value, colors.warning, colors.critical][cell.level as usize];
            for (face, size, text, x, y, color) in [(Face::Bold, size * 0.85, cell.label, x, y + dy, colors.label), (Face::Mono, size, cell.text.as_str(), x + label, y + vy, ink)] {
                // Nền màu không cần viền, chữ đã được chọn tương phản với nền.
                if o.background == "solid" { c.text(face, size, text, (x, y), 1e5, color) } else { c.text_outlined(face, size, text, (x, y), color, colors.outline) }
            }
        }
        c.show(self.hwnd.get(), self.corner.get().map(|(right, top)| (right - w, top)).or(at), 255);
        *slot = Some(c);
    }

    fn change(&self, f: impl FnOnce(&mut OverlayOptions)) {
        let _ = self.agent.host.update(|c| f(&mut c.tools.overlay));
        self.refresh(false);
    }

    fn menu(&self) {
        let o = self.agent.host.config().tools.overlay.clone();
        let auto = !matches!(o.text_color.as_str(), "light" | "dark");
        let items = [
            Some(("Mini_Horizontal", o.horizontal)),
            Some(("Mini_Temps", o.temps)),
            Some(("Mini_SizeSmall", o.size == "small")),
            Some(("Mini_SizeMedium", o.size == "medium")),
            Some(("Mini_SizeLarge", o.size == "large")),
            None,
            Some(("Mini_BgTransparent", o.background != "solid")),
            Some(("Mini_BgSolid", o.background == "solid")),
            None,
            Some(("Mini_TextAuto", auto)),
            Some(("Mini_TextLight", o.text_color == "light")),
            Some(("Mini_TextDark", o.text_color == "dark")),
            None,
            Some(("Mini_ClickThrough", false)),
            Some(("Mini_Hide", false)),
        ];
        let Some(picked) = popup(self.agent.shell.hwnd(), &items) else { return };
        match picked {
            "Mini_Horizontal" => self.change(|o| o.horizontal = !o.horizontal),
            "Mini_Temps" => self.change(|o| o.temps = !o.temps),
            "Mini_SizeSmall" => self.change(|o| o.size = "small".into()),
            "Mini_SizeMedium" => self.change(|o| o.size = "medium".into()),
            "Mini_SizeLarge" => self.change(|o| o.size = "large".into()),
            "Mini_BgTransparent" => self.change(|o| o.background = "transparent".into()),
            "Mini_BgSolid" => self.change(|o| o.background = "solid".into()),
            "Mini_TextAuto" => self.change(|o| o.text_color = "auto".into()),
            "Mini_TextLight" => self.change(|o| o.text_color = "light".into()),
            "Mini_TextDark" => self.change(|o| o.text_color = "dark".into()),
            "Mini_ClickThrough" => self.change(|o| o.click_through = true),
            _ => self.agent.shell.post(Task::Overlay(Some(false))),
        }
    }
}

/// Menu chuột phải tại con trỏ; trả khoá chữ của mục được chọn. None trong danh sách = vạch ngăn.
pub fn popup(owner: HWND, items: &[Option<(&'static str, bool)>]) -> Option<&'static str> {
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        for (i, item) in items.iter().enumerate() {
            let _ = match item {
                None => AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()),
                Some((key, on)) => AppendMenuW(menu, if *on { MF_CHECKED } else { MF_STRING }, i + 1, Wide::new(t(key).replace('&', "&&")).p()),
            };
        }
        let p = desktop::cursor();
        // Cửa sổ chủ phải ở trước thì bấm ra ngoài menu mới tự đóng.
        let _ = SetForegroundWindow(owner);
        let id = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY).0, p.x, p.y, owner, None).0;
        let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        items.get((id as usize).checked_sub(1)?)?.map(|x| x.0)
    }
}

impl Handler for Monitor {
    fn message(&self, h: HWND, msg: u32, _: WPARAM, l: LPARAM) -> Option<LRESULT> {
        match msg {
            // Cả cửa sổ là "thanh tiêu đề": Windows tự lo việc kéo.
            WM_NCHITTEST => Some(LRESULT(HTCAPTION as isize)),
            WM_SETCURSOR => unsafe {
                SetCursor(LoadCursorW(None, IDC_SIZEALL).ok());
                Some(LRESULT(1))
            },
            WM_NCLBUTTONDBLCLK => Some(LRESULT(0)),
            WM_EXITSIZEMOVE => {
                let r = desktop::bounds(h);
                self.corner.set(None);
                let s = window::primary_scale();
                let _ = self.agent.host.update(|c| (c.tools.overlay.left, c.tools.overlay.top) = (Some(r.x as f64 / s), Some(r.y as f64 / s)));
                None
            }
            WM_NCRBUTTONUP => {
                self.menu();
                Some(LRESULT(0))
            }
            WM_DPICHANGED => {
                let r = unsafe { *(l.0 as *const RECT) };
                self.scale.set(window::scale_at(r.left, r.top));
                self.refresh(false);
                Some(LRESULT(0))
            }
            _ => None,
        }
    }
}

impl Shell {
    pub fn set_overlay(&self, on: bool) {
        let mut slot = self.monitor.borrow_mut();
        if on && slot.is_none() {
            *self.agent.overlay.lock().unwrap() = Some(Values::default());
            match Monitor::open(&self.agent) {
                Ok(m) => *slot = Some(m),
                Err(e) => mw_core::log::error("overlay", e.message()),
            }
        } else if !on && let Some(m) = slot.take() {
            m.close();
        }
        let on = slot.is_some();
        if !on {
            *self.agent.overlay.lock().unwrap() = None;
        }
        self.agent.poke();
        if self.agent.host.config().tools.overlay.visible != on {
            let _ = self.agent.host.update(|c| c.tools.overlay.visible = on);
        }
    }
}
