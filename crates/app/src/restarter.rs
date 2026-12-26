//! Khởi động lại một app như Task Manager: đóng nhẹ (như bấm X) để app tự lưu, quá thời gian mới buộc dừng,
//! rồi mở lại bằng đúng lệnh khởi động của tiến trình gốc.
use crate::bridge::{self, cmd};
use mw_core::i18n::t;
use mw_core::log;
use mw_core::restart::{LaunchCommand, LaunchInfo, plan};
use mw_core::util::eq_ci;
use mw_win::{desktop, files, process};
use std::thread::sleep;
use std::time::{Duration, Instant};

fn wait_gone(pids: &[u32], limit: Duration) -> Vec<u32> {
    let start = Instant::now();
    loop {
        let left: Vec<u32> = pids.iter().copied().filter(|p| process::is_alive(*p)).collect();
        if left.is_empty() || start.elapsed() > limit {
            return left;
        }
        sleep(Duration::from_millis(250));
    }
}

/// Trả số tiến trình phải buộc dừng.
pub fn restart(name: &str, pids: &[u32]) -> Result<usize, String> {
    let explorer = eq_ci(name, "explorer");
    let infos: Vec<LaunchInfo> = process::snapshot()
        .iter()
        .filter(|p| pids.contains(&p.pid))
        .map(|p| LaunchInfo { pid: p.pid, parent: p.parent, command_line: process::command_line(p.pid), path: process::path(p.pid) })
        .collect();
    let mut commands = plan(&infos);
    if explorer && commands.is_empty() {
        commands.push(LaunchCommand { exe: "explorer.exe".into(), args: String::new() });
    }
    if commands.is_empty() {
        return Err(t("Restart_NoCommand"));
    }
    bridge::tell(cmd::WAKE, name); // app đang ngủ không xử lý được lệnh đóng
    desktop::close_windows(pids);
    let left = wait_gone(pids, Duration::from_secs(10));
    let killed = left.iter().filter(|p| bridge::kill(**p)).count();
    if !wait_gone(&left, Duration::from_secs(5)).is_empty() {
        return Err(t("Restart_StillRunning"));
    }
    sleep(Duration::from_millis(500));
    // Explorer bị dừng thì Windows thường tự mở lại thanh taskbar: mở thêm sẽ thừa một cửa sổ File Explorer.
    if explorer {
        sleep(Duration::from_millis(2500));
        if process::snapshot().iter().any(|p| eq_ci(&p.name, "explorer")) {
            return Ok(killed);
        }
    }
    let started = commands.iter().filter(|c| files::launch(&c.exe, &c.args)).count();
    log::info("restart", format!("{name}: buộc dừng {killed}, mở lại {started}/{}", commands.len()));
    if started == 0 { Err(t("Restart_StartFailed")) } else { Ok(killed) }
}
