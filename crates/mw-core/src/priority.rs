//! Quyết định ưu tiên CPU cho từng tiến trình. Nguyên tắc: không bao giờ Realtime, High phải bật riêng, không đụng
//! tiến trình được bảo vệ, app nền đang được dùng (cửa sổ trước) thì không hạ.
use crate::util::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Level {
    Idle,
    BelowNormal,
    Normal,
    AboveNormal,
    High,
}

/// Lựa chọn của người dùng cho một app trong danh sách chọn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AppChoice {
    Normal,
    Priority,
    Background,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct PriorityOptions {
    pub enabled: bool,
    /// Tự ưu tiên N app dùng nhiều nhất trong 7 ngày (theo thống kê sử dụng).
    pub top_used_count: i32,
    /// App người dùng chỉ định luôn được ưu tiên (tên process, không có .exe).
    pub pinned: Vec<String>,
    /// App nền ngốn tài nguyên sẽ bị hạ ưu tiên.
    pub background: Vec<String>,
    /// Cho phép mức High cho app ghim. Mặc định chỉ dùng AboveNormal.
    pub allow_high: bool,
    /// Hạ ưu tiên các app nền này khi đang mở file Excel nặng.
    pub throttle_when_excel_heavy: Vec<String>,
}

fn list(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

impl Default for PriorityOptions {
    fn default() -> Self {
        PriorityOptions {
            enabled: true,
            top_used_count: 3,
            pinned: vec![],
            background: list(&[
                "OneDrive", "Dropbox", "GoogleDriveFS", "MicrosoftEdgeUpdate", "GoogleUpdate", "msedgewebview2", "SearchIndexer", "TiWorker",
                "CompatTelRunner", "Teams", "ms-teams",
            ]),
            allow_high: false,
            throttle_when_excel_heavy: list(&["chrome", "msedge", "firefox", "browser", "Zalo", "Telegram", "OneDrive", "Teams", "ms-teams"]),
        }
    }
}

impl PriorityOptions {
    pub fn choice(&self, name: &str) -> AppChoice {
        if contains_ci(&self.pinned, name) {
            AppChoice::Priority
        } else if contains_ci(&self.background, name) {
            AppChoice::Background
        } else {
            AppChoice::Normal
        }
    }

    pub fn set_choice(&mut self, name: &str, choice: AppChoice) {
        let name = strip_exe(name);
        self.pinned.retain(|n| !eq_ci(n, name));
        self.background.retain(|n| !eq_ci(n, name));
        match choice {
            AppChoice::Priority => self.pinned.push(name.into()),
            AppChoice::Background => self.background.push(name.into()),
            AppChoice::Normal => {}
        }
    }
}

#[derive(Clone, Debug)]
pub struct ProcessSnapshot {
    pub pid: u32,
    pub name: String,
    /// None = không đọc được mức ưu tiên.
    pub current: Option<Level>,
    pub foreground: bool,
    pub cpu: f64,
    pub ram: i64,
    /// Tiến trình đang bật EcoQoS (tự bật, hoặc do app này bật khi hạ ưu tiên).
    pub eco: bool,
}

impl ProcessSnapshot {
    /// Tiến trình đang ở chế độ nền: ưu tiên dưới Normal hoặc bật EcoQoS. Chrome, Cốc Cốc, Edge, Brave tự đặt như vậy
    /// cho tab nền (Idle + EcoQoS) và tab nhìn thấy nhưng không dùng (Normal + EcoQoS).
    pub fn is_backgrounded(&self) -> bool {
        self.eco || self.current.is_some_and(|c| c < Level::Normal)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    pub pid: u32,
    pub name: String,
    pub target: Level,
    pub eco: bool,
    pub reason: &'static str,
}

/// Không bao giờ đổi ưu tiên: tiến trình hệ thống và phần mềm bảo mật.
const PROTECTED: [&str; 24] = [
    "System", "Idle", "Registry", "smss", "csrss", "wininit", "winlogon", "services", "lsass", "lsaiso", "svchost", "dwm", "fontdrvhost",
    "Memory Compression", "MsMpEng", "NisSrv", "SecurityHealthService", "audiodg", "conhost", "sihost", "ctfmon", "explorer",
    "ManagerWindows.App", "ManagerWindows.Service",
];

pub fn is_protected(name: &str) -> bool {
    contains_ci(&PROTECTED, name)
}

/// `overloading`: app nền đang làm máy quá tải/quá nóng, tạm hạ kể cả khi thuộc nhóm dùng nhiều.
pub fn decide(all: &[ProcessSnapshot], top_used: &[String], opt: &PriorityOptions, excel_heavy: bool, overloading: &CiSet) -> Vec<Decision> {
    if !opt.enabled && overloading.is_empty() {
        return vec![];
    }
    // Trình duyệt: chỉ tiến trình chính giữ cửa sổ, nhưng các tiến trình con cùng tên cũng đang phục vụ cửa sổ đó.
    let in_use = CiSet::new(all.iter().filter(|p| p.foreground).map(|p| &p.name));
    let pinned = CiSet::new(&opt.pinned);
    let top = CiSet::new(top_used.iter().take(opt.top_used_count.max(0) as usize));
    let background = CiSet::new(&opt.background);
    let excel_throttle = CiSet::new(&opt.throttle_when_excel_heavy);
    let boost = if opt.allow_high { Level::High } else { Level::AboveNormal };
    let mut out = vec![];
    for p in all {
        let Some(current) = p.current else { continue };
        if is_protected(&p.name) {
            continue;
        }
        let n = p.name.as_str();
        let (target, eco, reason) = if overloading.contains(n) && !in_use.contains(n) {
            (Level::BelowNormal, true, "overload")
        } else if !opt.enabled {
            continue; // tắt "Ưu tiên CPU" thì chỉ còn xử lý quá tải
        } else if excel_heavy && eq_ci(n, "EXCEL") {
            (boost, false, "excel-heavy")
        } else if pinned.contains(n) {
            (boost, false, "pinned")
        } else if excel_heavy && !p.foreground && excel_throttle.contains(n) {
            // Đang mở file Excel nặng: nhường tài nguyên cho Excel, kể cả app thuộc nhóm dùng nhiều.
            (Level::BelowNormal, true, "excel-heavy-throttle")
        } else if top.contains(n) {
            (Level::AboveNormal, false, "top-used")
        } else if !p.foreground && background.contains(n) {
            (Level::BelowNormal, true, "background")
        } else {
            continue;
        };
        // Không bao giờ kéo lên tiến trình đang ở chế độ nền. Trình duyệt tự hạ từng tab nền xuống Idle + EcoQoS;
        // nâng cả nhóm "chrome" lên AboveNormal khiến mọi tab nền chạy hết tốc lực, chen CPU với nhau
        // → máy bật lâu, mở nhiều tab là CPU lên 100%.
        if target > current && p.is_backgrounded() {
            continue;
        }
        out.push(Decision { pid: p.pid, name: p.name.clone(), target, eco, reason });
    }
    out
}
