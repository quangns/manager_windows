//! Chuyển data app sang ổ khác: đóng app, chuyển, làm tiếp, hoàn tác. Dùng cho cửa sổ và lúc gỡ cài đặt.
use crate::host::Host;
use mw_core::log;
use mw_core::relocation::*;
use mw_core::util::*;
use mw_win::{desktop, files, process};
use std::io;
use std::time::{Duration, Instant};

pub enum Failure {
    Precheck(Vec<PrecheckProblem>),
    Other(String),
}

impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Failure::Other(e.to_string())
    }
}

fn with_engine<T>(host: &Host, f: impl FnOnce(&Engine) -> T) -> T {
    let save = |r: &RelocationRecord| {
        if let Err(e) = host.db.save_relocation(r) {
            log::error("relocation", e);
        }
    };
    f(&Engine { links: &files::Junctions, volumes: &files::Drives, copier: &files::Robocopy, save: &save })
}

pub fn detect(host: &Host) -> Vec<DetectedFolder> {
    mw_core::relocation::detect(&files::Junctions, &host.profiles(), (host.config().relocation.unknown_folder_min_mb as i64) << 20, &Cancel::default())
}

pub fn running(names: &[String]) -> Vec<u32> {
    process::snapshot().iter().filter(|p| contains_ci(names, strip_exe(&p.name))).map(|p| p.pid).collect()
}

/// Đóng nhẹ (như bấm X) trước, quá thời gian mới buộc dừng.
pub fn close_all(names: &[String], timeout: Duration) -> bool {
    desktop::close_windows(&running(names));
    let start = Instant::now();
    while start.elapsed() < timeout && !running(names).is_empty() {
        std::thread::sleep(Duration::from_millis(500));
    }
    for pid in running(names) {
        let _ = process::kill(pid);
        process::wait_exit(pid, 5000);
    }
    std::thread::sleep(Duration::from_secs(1)); // đợi Windows nhả khoá file
    running(names).is_empty()
}

/// Thư mục đích riêng cho từng người dùng: `D:\AppDataMoved\<tên>`.
pub fn user_root(root: &str) -> String {
    join(root, &env("USERNAME"))
}

pub fn relocate(host: &Host, folder: &DetectedFolder, root: &str) -> Result<(), Failure> {
    let root = user_root(root);
    with_engine(host, |e| {
        let mut r = create(&folder.path, &root, Some(folder.profile.as_ref().map_or("custom", |p| &p.id)));
        let problems = e.precheck(&mut r);
        if !problems.is_empty() {
            return Err(Failure::Precheck(problems));
        }
        files::ensure_private(&root)?;
        (e.save)(&r);
        e.run(&mut r, &Cancel::default())?;
        log::info("relocation", format!("{} -> {}", r.source, r.target));
        Ok(())
    })
}

pub fn resume(host: &Host, r: &mut RelocationRecord) -> io::Result<()> {
    with_engine(host, |e| e.run(r, &Cancel::default()))
}

pub fn rollback(host: &Host, r: &mut RelocationRecord) -> io::Result<()> {
    with_engine(host, |e| e.rollback(r, &Cancel::default()))?;
    log::info("relocation", format!("hoàn tác {}", r.source));
    Ok(())
}

pub fn delete_backup(host: &Host, r: &mut RelocationRecord) -> io::Result<()> {
    with_engine(host, |e| e.delete_backup(r))
}

/// Hoàn tác tất cả (khi gỡ cài đặt: `ManagerWindows.App.exe --rollback-all`). Trả (số xong, số lỗi).
pub fn rollback_all(host: &Host) -> (usize, usize) {
    let profiles = host.profiles();
    let (mut ok, mut failed) = (0, 0);
    for mut r in host.db.active_relocations().unwrap_or_default() {
        if let Some(p) = profiles.iter().find(|p| Some(&p.id) == r.app_id.as_ref()) {
            close_all(&p.process_names, Duration::from_secs(10));
        }
        match rollback(host, &mut r) {
            Ok(()) => ok += 1,
            Err(e) => {
                log::error("rollback-all", format!("{}: {e}", r.source));
                failed += 1;
            }
        }
    }
    (ok, failed)
}
