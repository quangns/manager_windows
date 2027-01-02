//! Cửa sổ chính: tiến trình riêng, chỉ sống khi đang mở. Mỗi tab một module, dữ liệu chỉ tải khi mở tab.
mod cleanup;
mod dashboard;
mod diskusage;
mod health;
mod hibernation;
mod icons;
mod kit;
mod loadhistory;
mod picker;
mod priority;
mod processes;
mod relocation;
mod settings;
mod suggestions;
mod tools;
mod usage;

slint::include_modules!();

use crate::agent::{is_dark, window_event};
use crate::bridge::{self, Navigate, cmd};
use crate::host::{self, Host};
use kit::*;
use mw_core::i18n::{f, t};
use mw_core::log;
use mw_win::instance::Event;
use mw_win::{Wide, desktop};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{CloseRequestResponse, ComponentHandle, Model, PhysicalPosition, PhysicalSize, SharedString, Timer, TimerMode, VecModel};
use std::cell::{Cell as StdCell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::ValidateRect;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows::Win32::UI::WindowsAndMessaging::*;

const TABS: [&str; 13] = ["dashboard", "health", "cleanup", "suggestions", "diskusage", "relocation", "usage", "processes", "loadhistory", "hibernation", "priority", "tools", "settings"];

/// Một tab. `show` khi mở tab hoặc cần tải lại, `tick` mỗi 2 giây khi đang xem.
trait Page {
    fn show(&self);
    fn tick(&self) {}
    fn hide(&self) {}
    /// Đổi ngôn ngữ: dựng lại những chữ đã đưa sang giao diện.
    fn relabel(&self) {}
}

/// Đồ dùng chung cho mọi tab.
pub struct Ctx {
    pub host: Arc<Host>,
    win: slint::Weak<MainWindow>,
    states: Rc<VecModel<TabState>>,
}

impl Ctx {
    fn win(&self) -> MainWindow {
        self.win.upgrade().expect("cửa sổ còn mở")
    }

    fn busy(&self, tab: usize) -> bool {
        self.states.row_data(tab).is_some_and(|s| s.busy)
    }

    fn state(&self, tab: usize, busy: bool, status: impl Into<SharedString>) {
        self.states.set_row_data(tab, TabState { busy, status: status.into() });
    }

    fn status(&self, tab: usize, status: impl Into<SharedString>) {
        self.state(tab, self.busy(tab), status);
    }

    /// Chạy việc nặng ở luồng nền, hiện thanh bận của tab. `done` trả câu trạng thái cuối. Đang bận thì bỏ qua.
    fn run<T: Send + 'static>(self: &Rc<Self>, tab: usize, job: impl FnOnce(&Host) -> T + Send + 'static, done: impl FnOnce(T) -> String + 'static) {
        if self.busy(tab) {
            return;
        }
        self.state(tab, true, t("Busy"));
        let (host, me) = (self.host.clone(), self.clone());
        work(move || job(&host), move |r| {
            me.state(tab, false, "");
            let s = done(r);
            me.status(tab, s);
        });
    }

    /// Dòng trạng thái dịch vụ nền ở chân thanh bên.
    fn service(&self, ok: bool) {
        let win = self.win();
        let app = win.global::<App>();
        app.set_service_ok(ok);
        app.set_service(t(if ok { "Nav_ServiceOk" } else if self.host.portable { "Nav_ServicePortable" } else { "Nav_ServiceMissing" }).into());
    }

    fn hwnd(&self) -> HWND {
        match self.win().window().window_handle().window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => HWND(h.hwnd.get() as *mut _),
            _ => HWND::default(),
        }
    }

    fn message(&self, text: &str, style: MESSAGEBOX_STYLE) -> bool {
        let r = self.dialog(|h| unsafe { MessageBoxW(Some(h), Wide::new(text).p(), Wide::new(t("App_Title")).p(), style) });
        r == IDYES || r == IDOK
    }
    fn confirm(&self, text: &str) -> bool {
        self.message(text, MB_YESNO | MB_ICONQUESTION)
    }
    fn info(&self, text: &str) {
        self.message(text, MB_OK | MB_ICONINFORMATION);
    }

    /// Mọi hộp thoại của Windows mở từ giao diện phải đi qua đây, xem [`Modal`].
    fn dialog<R>(&self, show: impl FnOnce(HWND) -> R) -> R {
        let _quiet = Modal::new(self.hwnd(), self.win.clone());
        show(self.hwnd())
    }

    /// Lưu cấu hình rồi báo phần chạy ngầm đọc lại.
    fn save(&self, change: impl FnOnce(&mut mw_core::config::AppConfig)) {
        let _ = self.host.update(change);
        work(|| bridge::tell(cmd::RELOAD, ()), |_| {});
    }
}

/// Hộp thoại của Windows mở ngay trong lúc xử lý nút bấm thì winit chưa vẽ được: mỗi WM_PAINT nó lại xin vẽ lần nữa,
/// lặp vô tận, ăn trọn một nhân CPU và hộp thoại phải chờ rất lâu mới hiện. Nên tạm coi như đã vẽ, đóng hộp thoại mới vẽ bù.
struct Modal(HWND, slint::Weak<MainWindow>);

const MODAL_ID: usize = 1;

unsafe extern "system" fn skip_paint(h: HWND, msg: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        if msg == WM_PAINT {
            let _ = ValidateRect(Some(h), None);
            return LRESULT(0);
        }
        DefSubclassProc(h, msg, w, l)
    }
}

impl Modal {
    fn new(h: HWND, win: slint::Weak<MainWindow>) -> Self {
        let _ = unsafe { SetWindowSubclass(h, Some(skip_paint), MODAL_ID, 0) };
        Modal(h, win)
    }
}

impl Drop for Modal {
    fn drop(&mut self) {
        let _ = unsafe { RemoveWindowSubclass(self.0, Some(skip_paint), MODAL_ID) };
        if let Some(win) = self.1.upgrade() {
            win.window().request_redraw();
        }
    }
}

fn error_text(e: impl std::fmt::Display) -> String {
    f("Error_Generic", &[("error", &e)])
}

struct Ui {
    ctx: Rc<Ctx>,
    pages: Vec<Box<dyn Page>>,
    dashboard: Rc<dashboard::Dashboard>,
    processes: Rc<processes::ProcessesTab>,
    priority: Rc<priority::PriorityTab>,
    current: StdCell<usize>,
    dark: StdCell<Option<bool>>,
    /// Đã bấm đóng nhưng còn việc chạy dở: ẩn đi, xong việc mới thoát.
    leaving: StdCell<bool>,
}

impl Ui {
    fn tab_changed(&self, i: usize) {
        if let Some(p) = self.pages.get(self.current.replace(i)) {
            p.hide();
        }
        if let Some(p) = self.pages.get(i) {
            p.show();
        }
    }

    fn navigate(&self, name: &str) {
        let Some(i) = TABS.iter().position(|x| *x == name) else { return };
        let app = self.ctx.win();
        let app = app.global::<App>();
        // Mở lại đúng tab đang chọn vẫn phải tải lại dữ liệu.
        if app.get_tab() == i as i32 { self.tab_changed(i) } else { app.set_tab(i as i32) }
    }

    /// Được gọi lên từ khay, thông báo hoặc lần mở app thứ hai.
    fn arrive(&self, n: Navigate) {
        match n.tab.as_deref() {
            None => {}
            Some("clean-now") => {
                self.navigate("dashboard");
                self.dashboard.clean();
            }
            Some("leftovers") => {
                self.navigate("processes");
                self.processes.open_leftovers();
            }
            // Cảnh báo app chạy ngầm ở khay: mở với bộ lọc "Chạy ngầm".
            Some("background") => {
                self.ctx.win().global::<Proc>().set_kind(2);
                self.navigate("processes");
            }
            Some(tab) => self.navigate(tab),
        }
        if let Some(path) = n.excel {
            self.priority.analyze(path);
        }
        let h = self.ctx.hwnd();
        unsafe {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let _ = SetForegroundWindow(h);
        }
    }

    fn apply_theme(&self) {
        let dark = is_dark(&self.ctx.host.config().theme);
        if self.dark.replace(Some(dark)) != Some(dark) {
            self.ctx.win().global::<Theme>().set_dark(dark);
            let on = dark as i32;
            let _ = unsafe { DwmSetWindowAttribute(self.ctx.hwnd(), DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const on).cast(), 4) };
        }
    }

    /// Vừa đổi ngôn ngữ: chữ trong giao diện tự tính lại, dữ liệu đã đưa sang thì từng trang dựng lại.
    fn relabel(&self) {
        let win = self.ctx.win();
        let app = win.global::<App>();
        app.set_edition(host::edition_label().into());
        self.ctx.service(app.get_service_ok());
        let tr = win.global::<Tr>();
        tr.set_rev(tr.get_rev() + 1);
        self.pages.iter().for_each(|p| p.relabel());
    }

    fn tick(&self) {
        let working = (0..TABS.len()).any(|i| self.ctx.busy(i));
        if self.leaving.get() && !working {
            let _ = slint::quit_event_loop();
        }
        if self.leaving.get() || unsafe { IsIconic(self.ctx.hwnd()) }.as_bool() {
            return;
        }
        self.apply_theme();
        // Có thể vừa kéo sang màn hình khác hoặc đổi độ phóng to.
        let b = desktop::bounds(self.ctx.hwnd());
        let (x, y) = (b.x + b.w / 2, b.y + b.h / 2);
        let (_, work_area) = desktop::monitor_at(x, y);
        fit(&self.ctx.win(), work_area.w, work_area.h, crate::agent::scale_at(x, y));
        if let Some(p) = self.pages.get(self.current.get()) {
            p.tick();
        }
    }
}

/// Bề rộng, bề cao (pixel) mà viền và thanh tiêu đề của Windows thêm vào cửa sổ.
fn frame(scale: f64) -> (i32, i32) {
    let mut r = RECT::default();
    let _ = unsafe { AdjustWindowRectExForDpi(&mut r, WS_OVERLAPPEDWINDOW, false, WS_EX_APPWINDOW, (96.0 * scale).round() as u32) };
    (r.right - r.left, r.bottom - r.top)
}

/// Cho cỡ tối thiểu của cửa sổ biết vùng làm việc rộng bao nhiêu (pixel).
fn fit(win: &MainWindow, work_w: i32, work_h: i32, scale: f64) {
    let (w, h) = frame(scale);
    win.set_fit_width(((work_w - w) as f64 / scale).floor() as f32);
    win.set_fit_height(((work_h - h) as f64 / scale).floor() as f32);
}

thread_local!(static UI: RefCell<Option<Rc<Ui>>> = const { RefCell::new(None) });

/// Dùng trong việc gửi từ luồng khác về luồng giao diện.
fn with_ui(f: impl FnOnce(&Rc<Ui>)) {
    let ui = UI.with_borrow(|u| u.clone());
    ui.inspect(f);
}

pub fn run(tab: Option<String>) -> Result<(), String> {
    let e = |e: slint::PlatformError| e.to_string();
    slint::BackendSelector::new().backend_name("winit".into()).renderer_name("software".into()).select().map_err(e)?;
    let host = Arc::new(Host::open(false)?);
    let win = MainWindow::new().map_err(e)?;
    win.global::<Tr>().on_lookup(|key, _| t(&key).into());
    let states = Rc::new(VecModel::from(vec![TabState::default(); TABS.len()]));
    let app = win.global::<App>();
    app.set_states(states.clone().into());
    app.set_edition(host::edition_label().into());
    win.global::<Theme>().set_dark(is_dark(&host.config().theme));

    let ctx = Rc::new(Ctx { host, win: win.as_weak(), states });
    let dashboard = dashboard::Dashboard::new(ctx.clone());
    let processes = processes::ProcessesTab::new(ctx.clone());
    let priority = priority::PriorityTab::new(ctx.clone());
    let pages: Vec<Box<dyn Page>> = vec![
        Box::new(dashboard.clone()),
        Box::new(health::HealthTab::new(ctx.clone())),
        Box::new(cleanup::CleanupTab::new(ctx.clone())),
        Box::new(suggestions::SuggestionsTab::new(ctx.clone())),
        Box::new(diskusage::DiskTab::new(ctx.clone())),
        Box::new(relocation::RelocationTab::new(ctx.clone())),
        Box::new(usage::UsageTab::new(ctx.clone())),
        Box::new(processes.clone()),
        Box::new(loadhistory::LoadTab::new(ctx.clone())),
        Box::new(hibernation::HibernationTab::new(ctx.clone())),
        Box::new(priority.clone()),
        Box::new(tools::ToolsTab::new(ctx.clone())),
        Box::new(settings::SettingsTab::new(ctx.clone())),
    ];
    let ui = Rc::new(Ui { ctx: ctx.clone(), pages, dashboard, processes, priority, current: StdCell::new(0), dark: Default::default(), leaving: Default::default() });
    UI.set(Some(ui.clone()));

    // Vừa màn hình nhỏ (laptop 1366×768) và nằm giữa màn hình đang dùng.
    let p = desktop::cursor();
    let (_, work_area) = desktop::monitor_at(p.x, p.y);
    let scale = crate::agent::scale_at(p.x, p.y);
    // `set_size` là phần bên trong: phải chừa cả viền và thanh tiêu đề, không thì cửa sổ thò xuống dưới taskbar.
    let (frame_w, frame_h) = frame(scale);
    let size = |want: f64, have: i32, frame: i32| (want * scale).min((have - frame) as f64 - 16.0 * scale).max(320.0) as i32;
    let (w, h) = (size(1240.0, work_area.w, frame_w), size(800.0, work_area.h, frame_h));
    fit(&win, work_area.w, work_area.h, scale);
    win.window().set_size(PhysicalSize::new(w as u32, h as u32));
    win.window().set_position(PhysicalPosition::new(work_area.x + (work_area.w - w - frame_w) / 2, work_area.y + (work_area.h - h - frame_h) / 2));

    app.on_navigate(|name| with_ui(|u| u.navigate(&name)));
    win.on_tab_changed(|i| with_ui(|u| u.tab_changed(i as usize)));
    win.window().on_close_requested(move || {
        with_ui(|u| {
            u.leaving.set(true);
            if !(0..TABS.len()).any(|i| u.ctx.busy(i)) {
                let _ = slint::quit_event_loop();
            }
        });
        CloseRequestResponse::HideWindow
    });

    let pid = std::process::id();
    for close in [false, true] {
        let name = window_event(pid, close);
        let ev = Event::create(Wide::new(&name).p()).map_err(|e| e.message())?;
        std::thread::Builder::new()
            .stack_size(256 << 10)
            .spawn(move || {
                while ev.wait(u32::MAX) {
                    if close {
                        on_ui(|| _ = slint::quit_event_loop());
                    } else {
                        let n: Navigate = bridge::ask(cmd::NAVIGATE, ()).unwrap_or_default();
                        on_ui(move || with_ui(|u| u.arrive(n)));
                    }
                }
            })
            .map_err(|e| e.to_string())?;
    }

    win.show().map_err(e)?;
    ui.apply_theme();
    work(|| bridge::service_ok(mw_core::ipc::cmd::PING, ()).ok, |ok| with_ui(|u| u.ctx.service(ok)));
    let first: Navigate = bridge::ask(cmd::NAVIGATE, ()).unwrap_or_default();
    let first = Navigate { tab: first.tab.clone().or(tab).or(Some("dashboard".into())), ..first };
    ui.arrive(first);
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_secs(2), || with_ui(|u| u.tick()));
    slint::run_event_loop_until_quit().map_err(e)?;
    ui.pages[ui.current.get()].hide();
    log::info("app", "đóng cửa sổ");
    Ok(())
}
