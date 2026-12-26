//! Dịch vụ nền của Manager Windows (quyền SYSTEM): dọn thư mục rác hệ thống theo lịch, đếm số lần mở app, và làm hộ app
//! những việc cần quyền cao. Mọi lệnh nhận từ pipe đều được kiểm tra; không có lệnh nào nhận đường dẫn file.
#![windows_subsystem = "windows"]
#![cfg(windows)]

mod cleaner;
mod commands;

use cleaner::Cleaner;
use mw_core::storage::Database;
use mw_core::util::{Cancel, contains_ci, env, now, strip_exe};
use mw_core::{ipc, log};
use mw_win::{files, pipe, sys, wmi};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::System::Services::*;
use windows::core::{PWSTR, w};

/// Chỉ SYSTEM và Administrators toàn quyền; người dùng đang đăng nhập được gọi lệnh, không được tạo thêm đầu pipe để giả dịch vụ.
const PIPE_ACL: &str = "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x0012019B;;;IU)";

static STOP: OnceLock<Cancel> = OnceLock::new();
static STATUS: AtomicIsize = AtomicIsize::new(0);

fn main() {
    let name = w!("ManagerWindowsService");
    let table = [
        SERVICE_TABLE_ENTRYW { lpServiceName: PWSTR(name.0.cast_mut()), lpServiceProc: Some(service_main) },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    // Chạy tay để thử thì chạy luôn tới khi bị đóng.
    if std::env::args().any(|a| a == "--console") || unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) }.is_err() {
        run();
    }
}

unsafe extern "system" fn service_main(_: u32, _: *mut PWSTR) {
    if let Ok(h) = unsafe { RegisterServiceCtrlHandlerW(w!("ManagerWindowsService"), Some(control)) } {
        STATUS.store(h.0 as isize, Ordering::Relaxed);
    }
    report(SERVICE_RUNNING);
    run();
    report(SERVICE_STOPPED);
}

unsafe extern "system" fn control(code: u32) {
    if code == SERVICE_CONTROL_STOP || code == SERVICE_CONTROL_SHUTDOWN {
        report(SERVICE_STOP_PENDING);
        stop().cancel();
    }
}

fn report(state: SERVICE_STATUS_CURRENT_STATE) {
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING { SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN } else { 0 },
        dwWaitHint: if state == SERVICE_STOP_PENDING { 10_000 } else { 0 },
        ..Default::default()
    };
    unsafe { _ = SetServiceStatus(SERVICE_STATUS_HANDLE(STATUS.load(Ordering::Relaxed) as _), &status) };
}

fn stop() -> &'static Cancel {
    STOP.get_or_init(Cancel::default)
}

fn run() {
    let dir = format!("{}\\ManagerWindows", env("ProgramData"));
    prepare(&dir);
    log::set_dir(format!("{dir}\\logs"));
    log::on_panic(|| ()); // Windows tự mở lại dịch vụ (install.ps1: sc failure)
    let db = match Database::open(&format!("{dir}\\service.db")) {
        Ok(db) => Arc::new(db),
        Err(e) => return log::error("service", e),
    };
    let cleaner = Arc::new(Cleaner::new(dir, db.clone()));
    let handler = commands::handler(cleaner.clone(), db.clone());
    std::thread::spawn(move || {
        if let Err(e) = pipe::serve(ipc::SERVICE_PIPE, PIPE_ACL, 8, handler) {
            log::error("pipe", e);
        }
    });
    let starts = Arc::new(Starts::default());
    let s = starts.clone();
    std::thread::spawn(move || s.watch());
    log::info("service", concat!("đã chạy, bản ", env!("CARGO_PKG_VERSION")));
    sys::purge_own_memory();
    let mut next = (Instant::now(), Instant::now() + Duration::from_secs(30));
    let mut purge = Instant::now();
    while !stop().is_set() {
        std::thread::sleep(Duration::from_millis(500));
        let t = Instant::now();
        if t >= next.0 {
            next.0 = t + Duration::from_secs(300);
            cleaner.run_if_due(stop());
        }
        if t >= next.1 {
            next.1 = t + Duration::from_secs(30);
            starts.flush(&db);
        }
        if t >= purge {
            purge = t + Duration::from_secs(86_400);
            log::delete_old(14);
            if let Err(e) = db.purge_usage(now() - chrono::Duration::days(90)) {
                log::error("service", e);
            }
        }
    }
    starts.flush(&db);
}

/// Thư mục dữ liệu chỉ SYSTEM và Administrators được ghi. File do người dùng thường tạo sẵn (để dịch vụ đọc nhầm) thì bỏ đi.
fn prepare(dir: &str) {
    let _ = std::fs::create_dir_all(dir);
    if sys::is_wine() {
        return; // Wine không lưu chủ sở hữu file
    }
    let _ = files::set_acl(dir, "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)");
    for f in ["service.db", "service.db-wal", "service.db-shm", "service.json"] {
        let f = format!("{dir}\\{f}");
        if std::path::Path::new(&f).exists() && !files::owned_by_admin(&f) {
            let _ = std::fs::remove_file(&f);
        }
    }
}

/// Đếm số lần mở app qua sự kiện của WMI, ghi gộp xuống đĩa mỗi 30 giây.
#[derive(Default)]
struct Starts(Mutex<Vec<(String, mw_core::Utc)>>);

/// Tiến trình hệ thống sinh liên tục, không có ý nghĩa thống kê.
const NOISE: [&str; 21] = [
    "conhost", "svchost", "backgroundTaskHost", "RuntimeBroker", "dllhost", "WmiPrvSE", "SearchProtocolHost", "SearchFilterHost", "taskhostw",
    "smartscreen", "consent", "WerFault", "audiodg", "sppsvc", "TrustedInstaller", "TiWorker", "MpCmdRun", "CompatTelRunner", "msedgewebview2",
    "crashpad_handler", "ManagerWindows.App",
];

impl Starts {
    fn watch(&self) {
        let r = wmi::watch_process_starts(|name| {
            if let Some(n) = name.as_deref().map(strip_exe).filter(|n| !n.is_empty() && !contains_ci(&NOISE, n)) {
                self.0.lock().unwrap().push((n.to_string(), now()));
            }
            !stop().is_set()
        });
        if let Err(e) = r {
            log::error("starts", format!("không theo dõi được việc mở app: {}", e.message()));
        }
    }

    fn flush(&self, db: &Database) {
        let items = std::mem::take(&mut *self.0.lock().unwrap());
        if !items.is_empty()
            && let Err(e) = db.add_process_starts(&items)
        {
            log::error("starts", e);
        }
    }
}
