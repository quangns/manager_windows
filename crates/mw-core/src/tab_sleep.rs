//! Ngủ đông tab trình duyệt: bật Memory Saver có sẵn của Chrome / Cốc Cốc / Brave bằng chính sách Windows.
//! Tab nền lâu không dùng bị trình duyệt "discard" để trả RAM; bấm vào tab thì trình duyệt tự tải lại.
//! Nguyên tắc: chỉ ghi/xoá những mục do Manager Windows đặt; mục quản trị viên đã đặt thì để nguyên.
use crate::util::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Browser {
    Chrome,
    CocCoc,
    Brave,
}

/// Mức tiết kiệm (giá trị chính sách MemorySaverModeSavings): càng cao, tab càng sớm được cho ngủ.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Savings {
    Moderate = 0,
    Balanced = 1,
    Maximum = 2,
}

/// Trang chat / họp trực tuyến: ngủ là lỡ tin nhắn, rớt cuộc gọi.
pub const DEFAULT_EXCEPTIONS: [&str; 4] = ["chat.zalo.me", "meet.google.com", "teams.microsoft.com", "web.telegram.org"];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct TabSleepOptions {
    /// Tắt sẵn: bật thì trình duyệt sẽ hiện dòng "do tổ chức của bạn quản lý".
    pub enabled: bool,
    pub savings: Savings,
    pub browsers: Vec<Browser>,
    /// Mẫu URL không bao giờ cho ngủ (cú pháp URL blocklist của Chromium).
    pub exceptions: Vec<String>,
}

impl Default for TabSleepOptions {
    fn default() -> Self {
        TabSleepOptions {
            enabled: false,
            savings: Savings::Balanced,
            browsers: Browser::ALL.to_vec(),
            exceptions: DEFAULT_EXCEPTIONS.map(String::from).to_vec(),
        }
    }
}

pub struct BrowserInfo {
    pub name: &'static str,
    /// Khoá chính sách dưới HKLM. Chrome và Brave theo tài liệu của hãng. Cốc Cốc chưa xác minh trên máy thật
    /// (kiểm tra ở coccoc://policy); nếu sai chỉ cần sửa ở đây.
    pub policy_key: &'static str,
    pub process: &'static str,
    /// Phần đường dẫn sau Program Files / LocalAppData.
    pub install: &'static str,
}

impl Browser {
    pub const ALL: [Browser; 3] = [Browser::Chrome, Browser::CocCoc, Browser::Brave];

    pub fn info(self) -> BrowserInfo {
        match self {
            Browser::Chrome => BrowserInfo {
                name: "Google Chrome",
                policy_key: r"SOFTWARE\Policies\Google\Chrome",
                process: "chrome",
                install: r"Google\Chrome\Application\chrome.exe",
            },
            Browser::CocCoc => BrowserInfo {
                name: "Cốc Cốc",
                policy_key: r"SOFTWARE\Policies\CocCoc\Browser",
                process: "browser",
                install: r"CocCoc\Browser\Application\browser.exe",
            },
            Browser::Brave => BrowserInfo {
                name: "Brave",
                policy_key: r"SOFTWARE\Policies\BraveSoftware\Brave",
                process: "brave",
                install: r"BraveSoftware\Brave-Browser\Application\brave.exe",
            },
        }
    }

    pub fn key(self) -> String {
        format!("{self:?}")
    }

    pub fn install_paths(self) -> Vec<String> {
        ["%ProgramFiles%", "%ProgramFiles(x86)%", "%LOCALAPPDATA%"].map(|r| expand_env(&format!("{r}\\{}", self.info().install))).to_vec()
    }
}

/// Một thao tác registry dưới khoá chính sách của trình duyệt (HKLM).
#[derive(Clone, Debug, PartialEq)]
pub enum PolicyOp {
    SetDword(String, &'static str, u32),
    SetString(String, String, String),
    DeleteValue(String, &'static str),
    DeleteKey(String),
}

/// Giá trị chính sách đang có trên máy (None = chưa đặt).
#[derive(Clone, Debug, Default)]
pub struct PolicySnapshot {
    pub enabled: Option<u32>,
    pub savings: Option<u32>,
    pub has_exceptions: bool,
}

/// Yêu cầu bật/tắt (từ app gửi cho dịch vụ nền hoặc cho chính app chạy quyền Admin ở bản portable).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TabSleepRequest {
    pub enabled: bool,
    pub savings: i32,
    pub browsers: Vec<String>,
    pub exceptions: Vec<String>,
}

/// Kết quả từng trình duyệt: applied = đã bật; conflicts = mục quản trị viên đã đặt nên bỏ qua.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct TabSleepResult {
    pub browser: String,
    pub applied: bool,
    pub conflicts: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PolicyPlan {
    pub ops: Vec<PolicyOp>,
    /// Các mục app sở hữu sau khi làm.
    pub owned: BTreeSet<String>,
    /// Các mục bỏ qua vì quản trị viên đã đặt.
    pub conflicts: Vec<String>,
}

pub const ENABLED_VALUE: &str = "HighEfficiencyModeEnabled";
pub const SAVINGS_VALUE: &str = "MemorySaverModeSavings";
pub const EXCEPTIONS_KEY: &str = "TabDiscardingExceptions";
const MAX_EXCEPTIONS: usize = 100;

pub fn plan(browser: Browser, enable: bool, savings: u32, exceptions: &[String], current: &PolicySnapshot, owned: &BTreeSet<String>) -> PolicyPlan {
    let key = browser.info().policy_key.to_string();
    let ex_key = format!("{key}\\{EXCEPTIONS_KEY}");
    let mut p = PolicyPlan::default();
    if !enable {
        for v in [ENABLED_VALUE, SAVINGS_VALUE] {
            if owned.contains(v) {
                p.ops.push(PolicyOp::DeleteValue(key.clone(), v));
            }
        }
        if owned.contains(EXCEPTIONS_KEY) {
            p.ops.push(PolicyOp::DeleteKey(ex_key));
        }
        return p;
    }
    p.owned = owned.clone();
    for (item, present, value) in [(ENABLED_VALUE, current.enabled.is_some(), 1), (SAVINGS_VALUE, current.savings.is_some(), savings)] {
        if !present || owned.contains(item) {
            p.ops.push(PolicyOp::SetDword(key.clone(), item, value));
            p.owned.insert(item.into());
        } else {
            p.conflicts.push(item.into());
        }
    }
    if current.has_exceptions && !owned.contains(EXCEPTIONS_KEY) {
        p.conflicts.push(EXCEPTIONS_KEY.into());
        return p;
    }
    // Ghi lại cả danh sách: xoá khoá cũ rồi tạo các giá trị 1..n (cách Chromium đọc chính sách dạng danh sách).
    if owned.contains(EXCEPTIONS_KEY) {
        p.ops.push(PolicyOp::DeleteKey(ex_key.clone()));
    }
    let mut seen = CiSet::default();
    let list: Vec<&str> = exceptions.iter().map(|e| e.trim()).filter(|e| !e.is_empty() && seen.insert(e)).collect();
    for (i, e) in list.iter().enumerate() {
        p.ops.push(PolicyOp::SetString(ex_key.clone(), (i + 1).to_string(), e.to_string()));
    }
    if list.is_empty() {
        p.owned.remove(EXCEPTIONS_KEY);
    } else {
        p.owned.insert(EXCEPTIONS_KEY.into());
    }
    p
}

/// Kiểm tra yêu cầu trước khi ghi registry quyền cao (người gửi có thể là bất kỳ người dùng nào):
/// chỉ 3 trình duyệt đã biết, mức 0–2, tối đa 100 mẫu URL hợp lệ.
pub fn validate(r: &TabSleepRequest) -> Result<Vec<Browser>, &'static str> {
    if !(0..=2).contains(&r.savings) {
        return Err("Mức tiết kiệm không hợp lệ");
    }
    let mut browsers = vec![];
    for b in &r.browsers {
        browsers.push(*Browser::ALL.iter().find(|x| x.key() == *b).ok_or("Trình duyệt không hỗ trợ")?);
    }
    if r.exceptions.len() > MAX_EXCEPTIONS || !r.exceptions.iter().all(|e| is_valid_exception(e)) {
        return Err("Danh sách trang không hợp lệ");
    }
    Ok(browsers)
}

/// Mẫu URL hợp lệ: không rỗng, ≤ 200 ký tự, chỉ gồm ký tự được phép trong URL.
pub fn is_valid_exception(p: &str) -> bool {
    let p = p.trim();
    !p.is_empty() && p.len() <= 200 && p.chars().all(|c| c.is_ascii_alphanumeric() || "-._~:/?#[]@!$&'()*+,;=%".contains(c))
}

/// Tách ô nhập (mỗi dòng hoặc dấu phẩy một mẫu) → danh sách hợp lệ + các dòng bị bỏ.
pub fn parse_exceptions(text: &str) -> (Vec<String>, Vec<String>) {
    let (mut valid, mut invalid) = (vec![], vec![]);
    for raw in text.split(['\r', '\n', ',']).map(str::trim).filter(|s| !s.is_empty()) {
        if !is_valid_exception(raw) || valid.len() >= MAX_EXCEPTIONS {
            invalid.push(raw.to_string());
        } else if !contains_ci(&valid, raw) {
            valid.push(raw.to_string());
        }
    }
    (valid, invalid)
}
