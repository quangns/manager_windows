//! Manager Windows. Một exe, hai vai: mặc định chạy ngầm ở khay (rất nhẹ, không nạp giao diện);
//! `--ui` là cửa sổ, do phần chạy ngầm mở khi cần và thoát hẳn khi đóng.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod agent;
#[cfg(windows)]
mod bridge;
#[cfg(windows)]
mod elevate;
#[cfg(windows)]
mod fragmentation;
#[cfg(windows)]
mod host;
#[cfg(windows)]
mod mover;
#[cfg(windows)]
mod restarter;
#[cfg(windows)]
mod tabsleep;
#[cfg(windows)]
mod texts;
#[cfg(windows)]
mod ui;

#[cfg(windows)]
fn main() {
    use mw_core::log;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let after = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let has = |name: &str| args.iter().any(|a| a == name);
    // Khởi động lại (ví dụ sau khi đổi nơi lưu dữ liệu): chờ phiên cũ thoát hẳn.
    if let Some(pid) = after("--wait-pid").and_then(|p| p.parse().ok()) {
        mw_win::process::wait_exit(pid, 20_000);
    }
    let result = if has("--rollback-all") {
        rollback_all()
    } else if let Some(i) = args.iter().position(|a| a == tabsleep::ARG) {
        Ok(tabsleep::helper(args.get(i + 1..).unwrap_or_default()))
    } else if let Some(i) = args.iter().position(|a| a == fragmentation::ARG) {
        Ok(fragmentation::helper(args.get(i + 1..).unwrap_or_default()))
    } else if has("--ui") {
        log::on_panic(|| ());
        ui::run(after("--tab")).map(|()| 0)
    } else {
        log::on_panic(revive(std::time::Instant::now()));
        agent::run(!has("--tray"), after("--tab")).map(|()| 0)
    };
    let code = result.unwrap_or_else(|e| {
        log::error("app", &e);
        agent::ask(&e, windows::Win32::UI::WindowsAndMessaging::MB_ICONERROR);
        1
    });
    std::process::exit(code);
}

/// Phần chạy ngầm bị sập: mở lại ngay để đánh thức app đang ngủ đông và giữ biểu tượng ở khay.
/// Sập ngay sau khi mở thì thôi, tránh mở đi mở lại mãi.
#[cfg(windows)]
fn revive(started: std::time::Instant) -> impl Fn() + Send + Sync + 'static {
    move || {
        if started.elapsed().as_secs() >= 60 {
            let _ = std::process::Command::new(host::exe()).args(["--tray", "--wait-pid", &std::process::id().to_string()]).spawn();
        }
    }
}

/// Gỡ cài đặt: hoàn tác mọi thư mục đã chuyển.
#[cfg(windows)]
fn rollback_all() -> Result<i32, String> {
    let host = host::Host::open(false)?;
    let (ok, failed) = mover::rollback_all(&host);
    if ok + failed > 0 {
        let text = mw_core::i18n::f("Reloc_RollbackAllResult", &[("ok", &ok), ("failed", &failed)]);
        agent::ask(&text, windows::Win32::UI::WindowsAndMessaging::MB_ICONINFORMATION);
    }
    Ok((failed > 0) as i32)
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Manager Windows chỉ chạy trên Windows.");
}
