//! Tìm tiến trình sót trong phiên người dùng. Chỉ đưa ra danh sách kèm lý do; dừng hay không do người dùng quyết.
use crate::Utc;
use crate::priority::is_protected;
use crate::util::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Một tiến trình với đủ thông tin để xét có phải tiến trình sót hay không.
#[derive(Clone, Debug, Default)]
pub struct ProcInfo {
    pub pid: u32,
    pub parent: u32,
    pub name: String,
    pub path: Option<String>,
    pub session: u32,
    pub start: Option<Utc>,
    pub has_window: bool,
    pub hung: bool,
    pub cpu_seconds: f64,
    pub ram: i64,
}

/// Lý do (cộng bit).
pub mod reason {
    /// Tiến trình cha đã thoát (hoặc PID của cha đã bị tiến trình khác dùng lại).
    pub const ORPHAN: u8 = 1;
    /// Cửa sổ không phản hồi.
    pub const NOT_RESPONDING: u8 = 2;
    /// Chạy ngầm lâu, gần như không dùng CPU nhưng giữ nhiều RAM.
    pub const IDLE_BACKGROUND: u8 = 4;
    /// App đã đóng hết cửa sổ nhưng các tiến trình vẫn chạy, giữ nhiều RAM.
    /// Ví dụ Chrome/Edge bật "tiếp tục chạy ứng dụng nền khi đóng trình duyệt".
    pub const WINDOW_CLOSED: u8 = 8;
}

/// Các tiến trình sót cùng tên gộp thành một dòng.
#[derive(Clone, Debug)]
pub struct LeftoverGroup {
    pub name: String,
    pub path: Option<String>,
    pub reasons: u8,
    pub pids: Vec<u32>,
    pub ram: i64,
    pub oldest: Option<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct LeftoverOptions {
    /// Tiến trình mới chạy chưa đủ lâu thì bỏ qua (installer, app đang khởi động…).
    pub min_age_minutes: i32,
    pub idle_hours: i32,
    pub idle_ram_mb: i32,
    /// CPU trung bình từ lúc chạy dưới mức này (% một nhân) coi là không hoạt động.
    pub idle_cpu_percent: f64,
    /// Báo ở khay khi phát hiện app treo hoặc tiến trình sót giữ từ ngần này RAM.
    pub notify: bool,
    pub notify_ram_mb: i32,
    pub ignored: Vec<String>,
    /// App đóng cửa sổ cuối cùng quá ngần này phút mà vẫn chạy thì coi là "đã đóng nhưng vẫn chạy".
    pub window_closed_minutes: i32,
    /// Chỉ báo khi cả app (mọi tiến trình cùng tên) giữ từ ngần này RAM.
    pub window_closed_ram_mb: i32,
    /// App hay chạy ngầm sau khi đóng cửa sổ: báo cả khi Manager Windows chưa kịp thấy cửa sổ của nó.
    pub lingering_apps: Vec<String>,
    /// Tự dừng app chạy ngầm lâu, không hoạt động (tắt sẵn).
    pub auto_stop_idle: bool,
    /// Tự dừng app đã đóng hết cửa sổ mà vẫn chạy ngầm (tắt sẵn).
    pub auto_stop_closed: bool,
}

impl Default for LeftoverOptions {
    fn default() -> Self {
        LeftoverOptions {
            min_age_minutes: 10,
            idle_hours: 2,
            idle_ram_mb: 100,
            idle_cpu_percent: 0.05,
            notify: true,
            notify_ram_mb: 500,
            ignored: vec![],
            window_closed_minutes: 5,
            window_closed_ram_mb: 150,
            lingering_apps: ["chrome", "msedge", "brave", "browser", "opera", "vivaldi"].map(String::from).to_vec(),
            auto_stop_idle: false,
            auto_stop_closed: false,
        }
    }
}

/// `last_window`: lần cuối thấy app (theo tên tiến trình, chữ thường) có cửa sổ; None = không theo dõi.
/// `keep_running`: app được phép chạy nền không cửa sổ (chat, mail, VPN, bộ gõ, nhạc, danh sách "không bao giờ ngủ").
#[allow(clippy::too_many_arguments)]
pub fn detect(
    all: &[ProcInfo], session: u32, self_pid: u32, now: Utc, opt: &LeftoverOptions, windows_dir: &str, last_window: Option<&HashMap<String, Utc>>,
    keep_running: &CiSet,
) -> Vec<LeftoverGroup> {
    let by_pid: HashMap<u32, &ProcInfo> = all.iter().map(|p| (p.pid, p)).collect();
    let in_windows = |p: &ProcInfo| !windows_dir.is_empty() && p.path.as_deref().is_some_and(|x| starts_with_ci(x, windows_dir));
    let age = |p: &ProcInfo| p.start.map(|s| (now - s).num_seconds());
    let mut apps: Vec<(String, Vec<(&ProcInfo, u8)>)> = vec![];
    let mut index: HashMap<String, usize> = HashMap::new();
    for p in all {
        if p.pid == self_pid || p.pid == 0 || p.pid == 4 || p.session != session || contains_ci(&opt.ignored, &p.name) {
            continue;
        }
        // conhost được bảo vệ khi chỉnh ưu tiên, nhưng conhost mồ côi (cửa sổ console đã đóng) là tiến trình sót điển hình.
        if is_protected(&p.name) && !eq_ci(&p.name, "conhost") {
            continue;
        }
        let mut r = if p.hung { reason::NOT_RESPONDING } else { 0 };
        let age = age(p);
        if !p.has_window {
            if age.is_none_or(|a| a >= opt.min_age_minutes as i64 * 60) && is_orphan(p, &by_pid) {
                r |= reason::ORPHAN;
            }
            if let Some(a) = age.filter(|a| *a >= opt.idle_hours as i64 * 3600)
                && !in_windows(p)
                && p.ram >= (opt.idle_ram_mb as i64) << 20
                && p.cpu_seconds / a as f64 * 100.0 < opt.idle_cpu_percent
            {
                r |= reason::IDLE_BACKGROUND;
            }
        }
        let i = *index.entry(p.name.to_lowercase()).or_insert_with(|| {
            apps.push((p.name.clone(), vec![]));
            apps.len() - 1
        });
        apps[i].1.push((p, r));
    }
    let mut out = vec![];
    for (name, mut ps) in apps {
        // App đã đóng cửa sổ nhưng vẫn chạy: xét cả app, vì RAM thường chia ra hàng chục tiến trình con nhỏ.
        let ram: i64 = ps.iter().map(|x| x.0.ram).sum();
        if !keep_running.contains(&name) && !ps.iter().any(|x| x.0.has_window || in_windows(x.0)) && ram >= (opt.window_closed_ram_mb as i64) << 20 {
            let closed = match last_window.and_then(|m| m.get(&name.to_lowercase())) {
                Some(last) => (now - *last).num_seconds() >= opt.window_closed_minutes as i64 * 60,
                None => {
                    let oldest = ps.iter().filter_map(|x| age(x.0)).max();
                    contains_ci(&opt.lingering_apps, &name) && oldest.is_none_or(|a| a >= opt.min_age_minutes as i64 * 60)
                }
            };
            if closed {
                ps.iter_mut().for_each(|x| x.1 |= reason::WINDOW_CLOSED);
            }
        }
        ps.retain(|x| x.1 != 0);
        if ps.is_empty() {
            continue;
        }
        out.push(LeftoverGroup {
            name,
            path: ps.iter().find_map(|x| x.0.path.clone()),
            reasons: ps.iter().fold(0, |r, x| r | x.1),
            pids: ps.iter().map(|x| x.0.pid).collect(),
            ram: ps.iter().map(|x| x.0.ram).sum(),
            oldest: ps.iter().filter_map(|x| x.0.start).min(),
        });
    }
    out.sort_by_key(|g| (g.reasons & reason::NOT_RESPONDING == 0, -g.ram));
    out
}

/// Nhóm được phép tự dừng theo tuỳ chọn. Không bao giờ tự dừng: app treo (có thể mất dữ liệu chưa lưu, để người dùng
/// tự quyết), app trong `never_stop` (danh sách "không bao giờ ngủ" + app chạy nền hợp lệ), app người dùng đã bỏ qua.
pub fn auto_stop_targets<'a>(groups: &'a [LeftoverGroup], opt: &LeftoverOptions, never_stop: &CiSet) -> Vec<&'a LeftoverGroup> {
    groups
        .iter()
        .filter(|g| {
            g.reasons & reason::NOT_RESPONDING == 0
                && !never_stop.contains(&g.name)
                && !contains_ci(&opt.ignored, &g.name)
                && (opt.auto_stop_idle && g.reasons & reason::IDLE_BACKGROUND != 0 || opt.auto_stop_closed && g.reasons & reason::WINDOW_CLOSED != 0)
        })
        .collect()
}

/// Cha không còn, hoặc PID của cha giờ là một tiến trình khởi động SAU con (PID bị dùng lại).
fn is_orphan(p: &ProcInfo, by_pid: &HashMap<u32, &ProcInfo>) -> bool {
    if p.parent == 0 || p.parent == 4 {
        return false; // tiến trình gốc của hệ thống
    }
    let Some(parent) = by_pid.get(&p.parent) else { return true };
    matches!((parent.start, p.start), (Some(ps), Some(cs)) if ps > cs)
}
