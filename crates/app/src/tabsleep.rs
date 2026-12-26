//! Ghi chính sách ngủ đông tab trình duyệt (HKLM, cần quyền cao), thử lần lượt: dịch vụ nền (bản cài đặt),
//! chính app nếu đang có quyền Administrator, rồi mở lại app bằng quyền Administrator với `--tab-sleep` (bản portable).
use crate::bridge;
use crate::elevate::{self, Failure};
use mw_core::ipc::cmd;
use mw_core::tab_sleep::{TabSleepRequest, TabSleepResult};
use mw_win::{policies, sys};

pub const ARG: &str = "--tab-sleep";

pub fn apply(r: &TabSleepRequest) -> Result<Vec<TabSleepResult>, Failure> {
    if bridge::service_ok(cmd::PING, ()).ok {
        return bridge::service(cmd::SET_BROWSER_TAB_SLEEP, r).map_err(Failure::Error);
    }
    if sys::is_elevated() {
        return policies::apply_request(r, None).map_err(Failure::Error);
    }
    elevate::call(ARG, r)
}

/// `--tab-sleep <file yêu cầu> <file kết quả>`: ghi chính sách rồi thoát, không hiện cửa sổ.
pub fn helper(files: &[String]) -> i32 {
    elevate::serve(files, |r: TabSleepRequest| policies::apply_request(&r, None))
}
