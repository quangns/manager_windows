//! Ghi chính sách ngủ đông tab trình duyệt (HKLM, cần quyền cao), thử lần lượt: dịch vụ nền (bản cài đặt),
//! chính app nếu đang có quyền Administrator, rồi mở lại app bằng quyền Administrator với `--tab-sleep` (bản portable).
use crate::{bridge, host};
use mw_core::ipc::cmd;
use mw_core::tab_sleep::{TabSleepRequest, TabSleepResult};
use mw_win::windows::Win32::Foundation::ERROR_CANCELLED;
use mw_win::{files, policies, sys};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub const ARG: &str = "--tab-sleep";

pub enum Failure {
    /// Bấm "Không" ở hộp thoại UAC.
    Cancelled,
    Error(String),
}

type Applied = Result<Vec<TabSleepResult>, String>;

pub fn apply(r: &TabSleepRequest) -> Result<Vec<TabSleepResult>, Failure> {
    if bridge::service_ok(cmd::PING, ()).ok {
        return bridge::service(cmd::SET_BROWSER_TAB_SLEEP, r).map_err(Failure::Error);
    }
    if sys::is_elevated() {
        return policies::apply_request(r, None).map_err(Failure::Error);
    }
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let dir = std::env::temp_dir().join("ManagerWindows");
    let ask = dir.join(format!("tab-sleep-{stamp}.json"));
    let answer = dir.join(format!("tab-sleep-{stamp}.result.json"));
    let result = elevated(r, &dir, &ask, &answer);
    let _ = std::fs::remove_file(ask);
    let _ = std::fs::remove_file(answer);
    result
}

/// Trao đổi với tiến trình quyền Administrator qua hai file tạm của người dùng.
fn elevated(r: &TabSleepRequest, dir: &PathBuf, ask: &PathBuf, answer: &PathBuf) -> Result<Vec<TabSleepResult>, Failure> {
    let error = |e: &dyn std::fmt::Display| Failure::Error(e.to_string());
    std::fs::create_dir_all(dir).map_err(|e| error(&e))?;
    std::fs::write(ask, serde_json::to_vec(r).unwrap_or_default()).map_err(|e| error(&e))?;
    let code = files::run_elevated(&host::exe(), &format!("{ARG} \"{}\" \"{}\"", ask.display(), answer.display()))
        .map_err(|e| if e.code() == ERROR_CANCELLED.to_hresult() { Failure::Cancelled } else { error(&e.message()) })?;
    let text = std::fs::read(answer).map_err(|_| error(&format!("Tiến trình quyền Administrator thoát với mã {code}")))?;
    serde_json::from_slice::<Applied>(&text).map_err(|e| error(&e))?.map_err(Failure::Error)
}

/// `--tab-sleep <file yêu cầu> <file kết quả>`: ghi chính sách rồi thoát, không hiện cửa sổ.
pub fn helper(files: &[String]) -> i32 {
    let [ask, answer, ..] = files else { return 2 };
    let read = || -> Result<TabSleepRequest, String> { serde_json::from_slice(&std::fs::read(ask).map_err(|e| e.to_string())?).map_err(|e| e.to_string()) };
    let r: Applied = read().and_then(|r| policies::apply_request(&r, None));
    let saved = std::fs::write(answer, serde_json::to_vec(&r).unwrap_or_default()).is_ok();
    !(r.is_ok() && saved) as i32
}
