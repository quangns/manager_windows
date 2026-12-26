//! Ghi log ra file `logs/app-yyyyMMdd.log` trong thư mục dữ liệu.
use chrono::Local;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn set_dir(dir: impl Into<PathBuf>) {
    *DIR.lock().unwrap() = Some(dir.into());
}

fn write(level: &str, source: &str, msg: &str) {
    if let Some(dir) = DIR.lock().unwrap().as_ref() {
        append(dir, level, source, msg);
    }
}

fn append(dir: &Path, level: &str, source: &str, msg: &str) {
    let _ = std::fs::create_dir_all(dir);
    let now = Local::now();
    let path = dir.join(now.format("app-%Y%m%d.log").to_string());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{} [{level}] {source}: {msg}", now.format("%H:%M:%S"));
    }
}

pub fn info(source: &str, msg: impl AsRef<str>) {
    write("INFO", source, msg.as_ref());
}

pub fn error(source: &str, err: impl std::fmt::Display) {
    write("ERROR", source, &err.to_string());
}

/// Lỗi làm sập app: ghi lại vị trí lỗi rồi chạy `after` (ví dụ mở lại app) trước khi Windows đóng tiến trình.
pub fn on_panic(after: impl Fn() + Send + Sync + 'static) {
    std::panic::set_hook(Box::new(move |info| {
        // try_lock: lỗi có thể xảy ra đúng lúc đang ghi log.
        if let Some(dir) = DIR.try_lock().ok().as_deref().and_then(Option::as_ref) {
            append(dir, "PANIC", "app", &info.to_string());
        }
        after();
    }));
}

/// Xoá log cũ hơn số ngày này để thư mục log không phình mãi.
pub fn delete_old(days: u64) {
    let Some(dir) = DIR.lock().unwrap().clone() else { return };
    let limit = std::time::Duration::from_secs(days * 86400);
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|d| d > limit));
        if old && e.file_name().to_string_lossy().starts_with("app-") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}
