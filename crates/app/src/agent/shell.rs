//! Luồng chính: cửa sổ ẩn nhận thông điệp, biểu tượng khay và menu, phím tắt toàn cục, gọi cửa sổ chính (tiến trình riêng).
use super::monitor::{Monitor, popup};
use super::window::{self, Handler};
use super::{Agent, Notice, capture, title, toast};
use crate::bridge::{self, Navigate};
use crate::host::{self, Host};
use mw_core::i18n::{f, t};
use mw_core::log;
use mw_core::tools::Hotkey;
use mw_core::util::join;
use mw_win::desktop::{self, Px};
use mw_win::instance::{Event, Lock};
use mw_win::{Wide, process, sys};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::{HashSet, VecDeque};
use std::process::{Child, Command};
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::INFINITE;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

const MUTEX: PCWSTR = w!(r"Local\ManagerWindows.App");
const SHOW: PCWSTR = w!(r"Local\ManagerWindows.App.Show");
const EXIT: PCWSTR = w!(r"Local\ManagerWindows.App.Exit");

/// Sự kiện gọi cửa sổ chính của tiến trình `pid` lên trước / đóng lại.
pub fn window_event(pid: u32, close: bool) -> String {
    format!(r"Local\ManagerWindows.Window.{pid}{}", if close { ".Close" } else { "" })
}

const WM_TASK: u32 = WM_APP + 1;
const WM_TRAY: u32 = WM_APP + 2;
const CAPTURE_TIMER: usize = 7;
/// Chọn biểu tượng khay bằng bàn phím (chưa có trong thư viện windows).
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;

pub enum Task {
    Open(Option<String>),
    Notify(Notice),
    ConfigChanged,
    Capture(capture::Mode),
    /// None = đảo trạng thái.
    Overlay(Option<bool>),
    OverlayTick,
    HotkeysPaused(bool),
    Toast(String),
    Restart,
}

/// Đầu gửi việc về luồng chính, dùng được từ mọi luồng.
#[derive(Default)]
pub struct Remote {
    hwnd: AtomicIsize,
    queue: Mutex<VecDeque<Task>>,
    navigate: Mutex<Navigate>,
}

impl Remote {
    pub fn hwnd(&self) -> HWND {
        HWND(self.hwnd.load(Ordering::Relaxed) as *mut _)
    }
    pub fn post(&self, task: Task) {
        self.queue.lock().unwrap().push_back(task);
        let h = self.hwnd();
        if !h.is_invalid() {
            let _ = unsafe { PostMessageW(Some(h), WM_TASK, WPARAM(0), LPARAM(0)) };
        }
    }
    pub fn take_navigation(&self) -> Navigate {
        std::mem::take(&mut self.navigate.lock().unwrap())
    }
}

/// Chế độ sáng/tối theo lựa chọn của người dùng ("auto" = theo Windows).
pub fn is_dark(theme: &str) -> bool {
    match theme {
        "dark" => true,
        "light" => false,
        _ => sys::prefers_dark(),
    }
}

pub struct Shell {
    pub agent: Arc<Agent>,
    pub monitor: RefCell<Option<Rc<Monitor>>>,
    window: RefCell<Option<Child>>,
    hotkeys: RefCell<Vec<&'static str>>,
    paused: Cell<bool>,
    balloon: RefCell<Notice>,
    taskbar_created: u32,
    closing: Cell<bool>,
    capture_mode: Cell<Option<capture::Mode>>,
}

static AGENT: OnceLock<Arc<Agent>> = OnceLock::new();

impl Shell {
    fn hwnd(&self) -> HWND {
        self.agent.shell.hwnd()
    }

    fn overlay_on(&self) -> bool {
        self.monitor.borrow().is_some()
    }

    // ---------------- Biểu tượng khay ----------------

    fn tray(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.hwnd(), uID: 1, ..Default::default() }
    }

    fn add_tray(&self) {
        let mut d = self.tray();
        d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        d.uCallbackMessage = WM_TRAY;
        copy(&mut d.szTip, &title());
        d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        unsafe {
            d.hIcon = LoadImageW(Some(window::instance()), PCWSTR(1 as _), IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_SHARED).map(|h| HICON(h.0)).unwrap_or_default();
            // Explorer vừa khởi động lại hoặc đang bận: biểu tượng cũ có thể còn, sửa thay vì thêm.
            if !Shell_NotifyIconW(NIM_ADD, &d).as_bool() {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
            }
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &d);
        }
    }

    fn notify(&self, n: Notice) {
        let mut d = self.tray();
        d.uFlags = NIF_INFO | NIF_SHOWTIP;
        d.dwInfoFlags = if n.warning { NIIF_WARNING } else { NIIF_INFO };
        copy(&mut d.szInfoTitle, &t("Notify_Title"));
        copy(&mut d.szInfo, &n.text);
        self.balloon.replace(n);
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) };
    }

    fn menu(&self) {
        let items = [Some(("Tray_Open", false)), Some(("Tray_CleanNow", false)), Some(("Tray_Relocation", false)), Some(("Tray_WakeAll", false)), None, Some(("Tray_Capture", false)), Some(("Tray_MiniMonitor", self.overlay_on())), None, Some(("Tray_Exit", false))];
        match popup(self.hwnd(), &items) {
            Some("Tray_Open") => self.open(Navigate::default()),
            Some("Tray_CleanNow") => self.open(Navigate { tab: Some("clean-now".into()), ..Default::default() }),
            Some("Tray_Relocation") => self.open(Navigate { tab: Some("relocation".into()), ..Default::default() }),
            Some("Tray_WakeAll") => self.agent.sleep.wake_all("tray"),
            Some("Tray_Capture") => self.capture_later(capture::Mode::Region, 300), // chờ menu khay tắt hẳn
            Some("Tray_MiniMonitor") => self.agent.shell.post(Task::Overlay(None)),
            Some("Tray_Exit") => self.exit(),
            _ => {}
        }
    }

    // ---------------- Cửa sổ chính ----------------

    /// Tiến trình cửa sổ đang chạy, nếu có.
    fn window_pid(&self) -> Option<u32> {
        let mut w = self.window.borrow_mut();
        let running = w.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)));
        if !running {
            *w = None;
        }
        w.as_ref().map(|c| c.id())
    }

    fn open(&self, n: Navigate) {
        *self.agent.shell.navigate.lock().unwrap() = n;
        if let Some(pid) = self.window_pid() {
            let _ = unsafe { AllowSetForegroundWindow(pid) };
            if Event::signal(Wide::new(window_event(pid, false)).p()) {
                return;
            }
            // Cửa sổ còn đang khởi động: nó tự hỏi nơi cần mở khi sẵn sàng.
            return;
        }
        match Command::new(host::exe()).arg("--ui").spawn() {
            Ok(c) => {
                let _ = unsafe { AllowSetForegroundWindow(c.id()) };
                self.window.replace(Some(c));
            }
            Err(e) => log::error("window", e),
        }
    }

    fn close_window(&self, wait: Duration) {
        let Some(pid) = self.window_pid() else { return };
        Event::signal(Wide::new(window_event(pid, true)).p());
        let end = Instant::now() + wait;
        while self.window_pid().is_some() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    // ---------------- Phím tắt ----------------

    fn apply_hotkeys(&self) {
        let h = Some(self.hwnd());
        for i in 0..self.hotkeys.take().len() {
            let _ = unsafe { UnregisterHotKey(h, i as i32) };
        }
        let cfg = self.agent.host.config();
        let k = &cfg.tools.hotkeys;
        let all = [("RegionCapture", &k.region_capture), ("WindowCapture", &k.window_capture), ("FullCapture", &k.full_capture), ("TogglePin", &k.toggle_pin), ("ToggleOverlay", &k.toggle_overlay)];
        let mut status = std::collections::HashMap::new();
        let mut seen = HashSet::new();
        let mut names = vec![];
        for (name, text) in all {
            if !cfg.tools.hotkeys_enabled || text.trim().is_empty() || self.paused.get() {
                continue;
            }
            let key = Hotkey::parse(text).and_then(|k| Some((k.virtual_key()?, k)));
            let error = match key {
                None => t("Hotkey_Invalid"),
                Some((_, k)) if !seen.insert(k.to_string().to_lowercase()) => t("Hotkey_Duplicate"),
                Some((vk, k)) => {
                    let on = |b: bool, m: HOT_KEY_MODIFIERS| if b { m } else { HOT_KEY_MODIFIERS(0) };
                    let mods = MOD_NOREPEAT | on(k.ctrl, MOD_CONTROL) | on(k.alt, MOD_ALT) | on(k.shift, MOD_SHIFT) | on(k.win, MOD_WIN);
                    match unsafe { RegisterHotKey(h, names.len() as i32, mods, vk) } {
                        Ok(()) => {
                            names.push(name);
                            String::new()
                        }
                        Err(e) => {
                            log::info("hotkey", format!("không đăng ký được {k} ({name}): {}", e.message()));
                            t("Hotkey_Taken")
                        }
                    }
                }
            };
            status.insert(name.to_string(), error);
        }
        self.hotkeys.replace(names);
        if !self.paused.get() {
            self.agent.status.lock().unwrap().hotkeys = status;
        }
    }

    fn hotkey(&self, id: usize) {
        let name = self.hotkeys.borrow().get(id).copied();
        match name {
            Some("RegionCapture") => self.capture(capture::Mode::Region),
            Some("WindowCapture") => self.capture(capture::Mode::Window),
            Some("FullCapture") => self.capture(capture::Mode::Full),
            Some("TogglePin") => self.toggle_pin(),
            Some("ToggleOverlay") => self.set_overlay(!self.overlay_on()),
            _ => {}
        }
    }

    fn capture(&self, mode: capture::Mode) {
        capture::start(&self.agent, mode, self.window_pid().unwrap_or(0));
    }

    fn capture_later(&self, mode: capture::Mode, ms: u32) {
        self.capture_mode.set(Some(mode));
        unsafe { SetTimer(Some(self.hwnd()), CAPTURE_TIMER, ms, None) };
    }

    /// Ghim/bỏ ghim cửa sổ đang dùng, báo bằng thông báo nhỏ.
    fn toggle_pin(&self) {
        let Some(h) = desktop::foreground() else { return };
        self.toast(&pin(h).1);
    }

    fn toast(&self, text: &str) {
        toast::show(text, is_dark(&self.agent.host.config().theme));
    }

    // ---------------- Việc từ luồng khác ----------------

    fn run_tasks(&self) {
        loop {
            let Some(task) = self.agent.shell.queue.lock().unwrap().pop_front() else { return };
            match task {
                Task::Open(tab) => self.open(Navigate { tab, ..Default::default() }),
                Task::Notify(n) => self.notify(n),
                Task::Capture(m) => self.capture(m),
                Task::Overlay(on) => self.set_overlay(on.unwrap_or(!self.overlay_on())),
                Task::OverlayTick => {
                    let m = self.monitor.borrow().clone();
                    m.inspect(|m| m.tick());
                }
                Task::HotkeysPaused(on) => {
                    self.paused.set(on);
                    self.apply_hotkeys();
                }
                Task::Toast(s) => self.toast(&s),
                Task::ConfigChanged => {
                    self.apply_hotkeys();
                    self.add_tray(); // đổi ngôn ngữ: chữ gợi ý ở khay
                    let m = self.monitor.borrow().clone();
                    m.inspect(|m| m.refresh(true));
                }
                Task::Restart => {
                    // Mở phiên mới (chờ phiên này thoát) rồi thoát; phiên mới mở cửa sổ ở tab Cài đặt.
                    self.close_window(Duration::from_secs(5));
                    let me = std::process::id().to_string();
                    if let Err(e) = Command::new(host::exe()).args(["--wait-pid", &me, "--tab", "settings"]).spawn() {
                        log::error("restart", e);
                    }
                    self.exit();
                }
            }
        }
    }

    fn exit(&self) {
        if self.closing.replace(true) {
            return;
        }
        // Đóng mini monitor mà không đổi tuỳ chọn "hiện mini monitor".
        self.monitor.take().inspect(|m| m.close());
        self.close_window(Duration::from_secs(2));
        self.agent.shutdown();
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.tray());
            PostQuitMessage(0);
        }
    }
}

/// Đảo trạng thái "luôn trên cùng" của cửa sổ; trả (thành công, câu thông báo).
pub fn pin(h: HWND) -> (bool, String) {
    let w = desktop::describe(h);
    let title = if w.title.chars().count() > 60 { format!("{}…", w.title.chars().take(57).collect::<String>()) } else { w.title };
    let ok = desktop::set_topmost(h, !w.topmost);
    let key = if !ok { "Pin_Failed" } else if w.topmost { "Pin_Unpinned" } else { "Pin_Pinned" };
    (ok, f(key, &[("title", &title)]))
}

fn copy(to: &mut [u16], s: &str) {
    to.fill(0);
    let n = to.len() - 1;
    s.encode_utf16().take(n).enumerate().for_each(|(i, c)| to[i] = c);
}

impl Handler for Shell {
    fn message(&self, _: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_TASK => self.run_tasks(),
            WM_HOTKEY => self.hotkey(w.0),
            WM_TIMER if w.0 == CAPTURE_TIMER => {
                let _ = unsafe { KillTimer(Some(self.hwnd()), CAPTURE_TIMER) };
                if let Some(m) = self.capture_mode.take() {
                    self.capture(m);
                }
            }
            WM_TRAY => match l.0 as u32 & 0xffff {
                NIN_SELECT | NIN_KEYSELECT => self.open(Navigate::default()),
                WM_CONTEXTMENU => self.menu(),
                NIN_BALLOONUSERCLICK => {
                    let n = self.balloon.borrow().clone();
                    self.open(Navigate { tab: Some(n.tab), excel: n.excel, ..Default::default() });
                }
                _ => {}
            },
            // Đổi sáng/tối trong Settings của Windows, hoặc đổi màn hình.
            WM_SETTINGCHANGE | WM_DISPLAYCHANGE => {
                let m = self.monitor.borrow().clone();
                m.inspect(|m| m.refresh(msg == WM_DISPLAYCHANGE));
                return None;
            }
            WM_ENDSESSION if w.0 != 0 => self.exit(),
            m if m == self.taskbar_created && m != 0 => self.add_tray(),
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

/// Cửa sổ vừa được đưa lên trước hoặc khôi phục từ thu nhỏ: đánh thức app nếu đang ngủ đông.
unsafe extern "system" fn on_window_event(_: HWINEVENTHOOK, _: u32, h: HWND, _: i32, _: i32, _: u32, _: u32) {
    let Some(a) = AGENT.get() else { return };
    if a.host.config().hibernation.enabled || a.sleep.any() {
        a.sleep.activated(desktop::app_pid_of(h));
    }
}

/// Thông tin bản đang chạy, để bản khác (cài đặt/portable, phiên bản khác) hỏi người dùng trước khi thay chỗ.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct Info {
    path: String,
    version: String,
    portable: bool,
    pid: u32,
}

impl Info {
    fn me() -> Info {
        Info { path: host::exe(), version: host::VERSION.into(), portable: host::is_portable(), pid: std::process::id() }
    }
    fn file() -> String {
        join(&host::local_dir(), "instance.json")
    }
    fn read() -> Option<Info> {
        serde_json::from_str(std::fs::read_to_string(Self::file()).ok()?.trim_start_matches('\u{feff}')).ok()
    }
    fn write(&self) {
        let _ = std::fs::create_dir_all(host::local_dir()).and_then(|()| std::fs::write(Self::file(), serde_json::to_string(self).unwrap_or_default()));
    }
    fn describe(&self) -> String {
        format!("v{} · {}\n{}", self.version, t(if self.portable { "Edition_Portable" } else { "Edition_Installed" }), self.path)
    }
}

/// Các tiến trình chạy ngầm khác của app trong phiên đăng nhập này (bỏ qua tiến trình chỉ hiện cửa sổ).
fn others(name: &str) -> Vec<u32> {
    let me = std::process::id();
    process::snapshot().iter().filter(|p| p.pid != me && p.session == sys::session() && mw_core::util::eq_ci(&p.name, name)).map(|p| p.pid).filter(|p| !Event::exists(Wide::new(window_event(*p, true)).p())).collect()
}

/// Mỗi người dùng chỉ chạy một phiên. Bản cài đặt và portable dùng chung khoá; nếu bản đang chạy là bản khác thì hỏi có thay không.
fn single_instance(tab: Option<&str>) -> Option<Lock> {
    let (lock, mine) = Lock::new(MUTEX).ok()?;
    if mine {
        return Some(lock);
    }
    let me = Info::me();
    let name = mw_core::util::strip_exe(mw_core::util::file_name(&me.path)).to_string();
    let running = others(&name);
    if running.is_empty() && lock.wait(3000) {
        return Some(lock);
    }
    let show = || {
        let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
        if !tab.is_some_and(|t| bridge::tell(bridge::cmd::OPEN, t)) {
            Event::signal(SHOW);
        }
        None
    };
    let other = Info::read().filter(|o| running.contains(&o.pid));
    let same = other.as_ref().is_some_and(|o| mw_core::util::eq_ci(&o.path, &me.path) && o.version == me.version && o.portable == me.portable);
    if running.is_empty() || same {
        return show();
    }
    let other = other.map_or_else(|| t("Instance_Unknown"), |o| o.describe());
    if !ask(&f("Instance_Other", &[("other", &other), ("me", &me.describe())]), MB_YESNO | MB_ICONQUESTION) {
        return show();
    }
    // Nhờ phiên kia tự thoát (trả lại mức ưu tiên, ghi nốt thống kê); không hiểu lệnh này thì buộc dừng.
    Event::signal(EXIT);
    if lock.wait(8000) {
        return Some(lock);
    }
    for p in running {
        if let Err(e) = process::kill(p) {
            log::error("instance", e);
        }
        process::wait_exit(p, 5000);
    }
    if lock.wait(5000) {
        return Some(lock);
    }
    ask(&t("Instance_CloseFailed"), MB_OK | MB_ICONWARNING);
    None
}

/// Hộp thoại của Windows; true nếu bấm Yes/OK.
pub fn ask(text: &str, style: MESSAGEBOX_STYLE) -> bool {
    let r = unsafe { MessageBoxW(None, Wide::new(text).p(), Wide::new(title()).p(), style | MB_SETFOREGROUND) };
    r == IDYES || r == IDOK
}

/// Chạy ngầm tới khi người dùng chọn Thoát. `tab` None = không mở cửa sổ (tự chạy lúc đăng nhập).
pub fn run(open: bool, tab: Option<String>) -> Result<(), String> {
    let Some(_lock) = single_instance(tab.as_deref()) else { return Ok(()) };
    Info::me().write();
    let agent = Arc::new(Agent::new(Host::open(true)?));
    let _ = AGENT.set(agent.clone());
    // App sắp sập vì lỗi không ngờ tới: đánh thức mọi app đang ngủ đông trước khi thoát.
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(a) = AGENT.get() {
            a.sleep.wake_from_last_run();
        }
        default(info);
    }));
    unsafe {
        let shell = Rc::new(Shell {
            agent: agent.clone(),
            monitor: Default::default(),
            window: Default::default(),
            hotkeys: Default::default(),
            paused: Default::default(),
            balloon: Default::default(),
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            closing: Default::default(),
            capture_mode: Default::default(),
        });
        // Cửa sổ thường (không phải message-only) để nhận thông điệp phát cho mọi cửa sổ: TaskbarCreated, tắt máy, đổi theme.
        let h = window::create("Manager Windows", WS_EX_TOOLWINDOW, Px::default(), shell.clone()).map_err(|e| e.message())?;
        agent.shell.hwnd.store(h.0 as isize, Ordering::Relaxed);
        let events = [Event::create(SHOW), Event::create(EXIT)];
        let events: Vec<Event> = events.into_iter().collect::<Result<_, _>>().map_err(|e: windows::core::Error| e.message())?;
        let handles: Vec<HANDLE> = events.iter().map(|e| e.raw()).collect();
        shell.add_tray();
        shell.apply_hotkeys();
        agent.start();
        if agent.host.config().tools.overlay.visible {
            shell.set_overlay(true);
        }
        let hook = |e| SetWinEventHook(e, e, None, Some(on_window_event), 0, 0, WINEVENT_OUTOFCONTEXT);
        let hooks = [hook(EVENT_SYSTEM_FOREGROUND), hook(EVENT_SYSTEM_MINIMIZEEND)];
        if open {
            agent.shell.post(Task::Open(tab));
        }
        let _ = PostMessageW(Some(h), WM_TASK, WPARAM(0), LPARAM(0));
        log::info("app", format!("{} chạy ngầm", host::edition_label()));

        'run: loop {
            let r = MsgWaitForMultipleObjectsEx(Some(&handles), INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            match r.0 {
                0 => shell.open(Navigate::default()),
                1 => shell.exit(),
                _ => {}
            }
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                if m.message == WM_QUIT {
                    break 'run;
                }
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        hooks.into_iter().for_each(|h| _ = UnhookWinEvent(h));
        let _ = DestroyWindow(h);
    }
    log::info("app", "đã thoát");
    Ok(())
}
