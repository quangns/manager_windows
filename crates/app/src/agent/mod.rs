//! Phần chạy ngầm ở khay: không nạp giao diện, chỉ gọi thẳng Windows nên rất nhẹ. Ba luồng:
//! luồng chính (khay, phím tắt, lớp phủ), luồng "nhịp" (đo đạc vài giây một lần) và luồng "chậm" (dọn rác, tìm tiến trình sót).
mod canvas;
mod capture;
mod hibernate;
mod load;
mod monitor;
mod priority;
mod shell;
mod slow;
mod thermal;
mod toast;
pub mod window;

use crate::bridge::{self, Status, cmd};
use crate::host::Host;
use mw_core::ipc::{Request, Response};
use mw_core::processes::{AppGroup, ProcessSample, group};
use mw_core::usage::UsageAggregator;
use mw_core::util::*;
use mw_core::{Utc, i18n::t, log};
use mw_win::{desktop, pipe, process, sys};
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub use shell::{ask, is_dark, pin, run, window_event};
pub use window::scale_at;

/// Thông báo ở khay; bấm vào thì mở cửa sổ ở `tab`.
#[derive(Clone, Debug, Default)]
pub struct Notice {
    pub text: String,
    pub tab: String,
    /// File Excel cần phân tích khi bấm vào.
    pub excel: Option<String>,
    pub warning: bool,
}

pub struct Agent {
    pub host: Host,
    pub shell: shell::Remote,
    pub thermal: thermal::Thermal,
    pub sleep: hibernate::Hibernation,
    scanner: Mutex<(process::Sampler, Vec<ProcessSample>, Option<Instant>)>,
    usage: Mutex<UsageAggregator>,
    /// App nền đang bị tạm hạ ưu tiên vì làm máy quá tải.
    overloading: Mutex<Vec<String>>,
    /// Lần cuối thấy mỗi app có cửa sổ (chữ thường), từ lúc chạy.
    last_window: Mutex<HashMap<String, Utc>>,
    pub status: Mutex<Status>,
    pub overlay: Mutex<Option<monitor::Values>>,
    stop: Cancel,
    wake: (Mutex<()>, Condvar),
    pulse: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Agent {
    fn new(host: Host) -> Agent {
        let state = join(&host.dir, "hibernated.json");
        Agent {
            usage: Mutex::new(UsageAggregator::new(host.config().usage.sample_seconds.max(1) as i64)),
            host,
            shell: Default::default(),
            thermal: Default::default(),
            sleep: hibernate::Hibernation::new(state),
            scanner: Default::default(),
            overloading: Default::default(),
            last_window: Default::default(),
            status: Default::default(),
            overlay: Default::default(),
            stop: Default::default(),
            wake: Default::default(),
            pulse: Default::default(),
        }
    }

    pub fn notify(&self, text: String, tab: &str) {
        self.shell.post(shell::Task::Notify(Notice { text, tab: tab.into(), ..Default::default() }));
    }

    /// Đánh thức các luồng nền (vừa đổi cấu hình hoặc đang thoát).
    fn poke(&self) {
        self.wake.1.notify_all();
    }

    fn sleep_until(&self, at: Instant) {
        let g = self.wake.0.lock().unwrap();
        let _ = self.wake.1.wait_timeout(g, at.saturating_duration_since(Instant::now()));
    }

    /// Bảng tiến trình dùng chung cho các việc chạy nền, dùng lại nếu chưa quá 4 giây.
    pub fn processes(&self) -> Vec<ProcessSample> {
        let mut s = self.scanner.lock().unwrap();
        if s.2.is_none_or(|t| t.elapsed() >= Duration::from_secs(4)) {
            s.1 = s.0.sample();
            s.2 = Some(Instant::now());
        }
        s.1.clone()
    }

    pub fn groups(&self) -> Vec<AppGroup> {
        group(&self.processes(), sys::session(), sys::windows_dir())
    }

    /// Lấy mẫu cửa sổ đang dùng.
    fn sample_usage(&self) {
        let cfg = self.host.config();
        let mut u = self.usage.lock().unwrap();
        if !cfg.usage.enabled {
            return u.close();
        }
        let exe = process::path(desktop::foreground_pid());
        u.sample(now(), exe.as_deref(), sys::idle_seconds() >= cfg.usage.idle_seconds as f64);
    }

    pub fn flush_usage(&self) {
        let sessions = self.usage.lock().unwrap().drain();
        if !sessions.is_empty()
            && let Err(e) = self.host.db.add_sessions(&sessions)
        {
            log::error("usage", e);
        }
    }

    fn leftovers(&self) -> Vec<mw_core::leftovers::LeftoverGroup> {
        let seen = self.last_window.lock().unwrap().clone();
        self.host.leftovers(&seen, &self.sleep.names())
    }

    /// Lệnh từ cửa sổ (chạy trên luồng của kênh).
    fn handle(&self, r: &Request) -> Result<Response, String> {
        Ok(match r.command.as_str() {
            cmd::STATUS => {
                let mut s = self.status.lock().unwrap().clone();
                s.pid = std::process::id();
                s.asleep = self.sleep.list();
                s.overloading = self.overloading.lock().unwrap().clone();
                s.overlay = self.overlay.lock().unwrap().is_some();
                Response::success(s)
            }
            cmd::NAVIGATE => Response::success(self.shell.take_navigation()),
            cmd::RELOAD => {
                self.host.reload();
                self.host.apply_autostart();
                self.shell.post(shell::Task::ConfigChanged);
                self.poke();
                Response::success(())
            }
            cmd::FLUSH_USAGE => {
                self.flush_usage();
                Response::success(())
            }
            cmd::THERMAL => Response::success(self.thermal.read(1800, true)),
            cmd::LEFTOVERS => Response::success(self.leftovers().into_iter().map(bridge::Leftover::from).collect::<Vec<_>>()),
            cmd::SLEEP => Response::success(self.sleep.now(&r.payload::<String>()?)),
            cmd::WAKE => {
                match r.payload::<String>()?.as_str() {
                    "" => self.sleep.wake_all("ui"),
                    name => self.sleep.wake(name, "ui"),
                }
                Response::success(())
            }
            cmd::CAPTURE => {
                let full = r.payload::<String>()? == "full";
                self.shell.post(shell::Task::Capture(if full { capture::Mode::Full } else { capture::Mode::Region }));
                Response::success(())
            }
            cmd::OVERLAY => {
                self.shell.post(shell::Task::Overlay(Some(r.payload()?)));
                Response::success(())
            }
            cmd::HOTKEYS_PAUSED => {
                self.shell.post(shell::Task::HotkeysPaused(r.payload()?));
                Response::success(())
            }
            cmd::TOAST => {
                self.shell.post(shell::Task::Toast(r.payload()?));
                Response::success(())
            }
            cmd::RESTART => {
                self.shell.post(shell::Task::Restart);
                Response::success(())
            }
            cmd::OPEN => {
                self.shell.post(shell::Task::Open(Some(r.payload()?)));
                Response::success(())
            }
            _ => return Err("Lệnh không hỗ trợ".into()),
        })
    }

    /// Khởi động các luồng nền.
    fn start(self: &Arc<Self>) {
        self.host.apply_autostart();
        self.sleep.wake_from_last_run();
        let a = self.clone();
        *self.pulse.lock().unwrap() = Some(spawn("nhip", move || a.pulse()));
        let a = self.clone();
        spawn("cham", move || slow::run(&a));
        let a = self.clone();
        spawn("kenh", move || {
            let b = a.clone();
            let h = Arc::new(move |r: Request, _: Option<u32>| b.handle(&r).unwrap_or_else(Response::fail));
            if let Err(e) = pipe::serve(&bridge::pipe_name(), &bridge::pipe_acl(), 8, h) {
                log::error("pipe", e.message());
            }
        });
    }

    /// Luồng nhịp: mọi việc đo đạc chạy lần lượt trên một luồng, mỗi việc một chu kỳ riêng.
    fn pulse(&self) {
        let mut load = load::Recorder::default();
        let mut prio = priority::Controller::default();
        let mut alerts = mw_core::processes::BackgroundAlerts::default();
        let mut meters = monitor::Meters::default();
        let start = Instant::now();
        let every = |s: u64| Duration::from_secs(s);
        // (chu kỳ, lần chạy kế tiếp): mini monitor/đánh thức, thống kê, ghi thống kê, ưu tiên, lịch sử tải, cảnh báo, ngủ đông
        let mut due = [start, start, start + every(60), start + every(2), start + every(3), start + every(12), start + every(15)];
        while !self.stop.is_set() {
            let t = Instant::now();
            let mut ready = |i: usize, gap: Duration| {
                let r = t >= due[i];
                if r {
                    due[i] = t + gap;
                }
                r
            };
            let overlay = self.overlay.lock().unwrap().is_some();
            if ready(0, every(1)) {
                if overlay {
                    meters.sample(self);
                } else if meters.any() {
                    meters = Default::default();
                }
                self.sleep.wake_check();
            }
            if ready(1, every(self.host.config().usage.sample_seconds.max(1) as u64)) {
                self.sample_usage();
            }
            if ready(2, every(60)) {
                self.flush_usage();
            }
            if ready(3, every(5)) {
                prio.tick(self);
            }
            if ready(4, every(10)) {
                load.tick(self);
            }
            if ready(5, every(10)) {
                self.background_alerts(&mut alerts);
            }
            if ready(6, every(30)) {
                self.sleep.tick(self);
            }
            // Nhịp 1 giây chỉ cần khi mini monitor đang hiện hoặc có app đang ngủ.
            let fast = overlay || meters.any() || self.sleep.any();
            let next = due.iter().enumerate().filter(|(i, _)| *i != 0 || fast).map(|x| *x.1).min().unwrap();
            self.sleep_until(next);
        }
        prio.stop(self);
        load.stop(self);
        self.usage.lock().unwrap().close();
        self.flush_usage();
    }

    fn background_alerts(&self, tracker: &mut mw_core::processes::BackgroundAlerts) {
        use mw_core::i18n::f;
        let cfg = self.host.config();
        if !cfg.monitor.alerts_enabled {
            return;
        }
        let groups = self.groups();
        for a in tracker.update(&groups, now(), &cfg.monitor) {
            let path = groups.iter().find(|g| eq_ci(&g.name, &a.name)).and_then(|g| g.path.as_deref());
            let app = crate::host::describe(&a.name, path);
            let msg = if a.cpu_over {
                f("Proc_AlertCpuMsg", &[("app", &app), ("cpu", &format!("{:.0}", a.cpu)), ("sec", &cfg.monitor.sustain_seconds)])
            } else {
                f("Proc_AlertRamMsg", &[("app", &app), ("ram", &format_bytes(a.ram))])
            };
            log::info("background-watch", &msg);
            self.notify(msg, "background");
        }
    }

    /// Trả lại mọi thứ đã đổi trên máy trước khi thoát.
    fn shutdown(&self) {
        self.stop.cancel();
        self.poke();
        self.sleep.wake_all("exit");
        // Luồng nhịp trả lại mức ưu tiên và ghi nốt lịch sử; kẹt quá lâu thì thôi, Windows đang chờ app thoát.
        let Some(t) = self.pulse.lock().unwrap().take() else { return };
        let end = Instant::now() + Duration::from_secs(4);
        while !t.is_finished() && Instant::now() < end {
            self.poke();
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new().name(name.into()).stack_size(512 << 10).spawn(f).expect("tạo luồng")
}

pub fn title() -> String {
    t("App_Title")
}
