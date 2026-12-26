//! Đo độ phân mảnh của ổ. Windows chỉ cho đo bằng quyền Administrator, còn quyền thường thì trả "lỗi không rõ" (mã 11),
//! nên chọn cách đo theo quyền đang có: chính app, dịch vụ nền (bản cài đặt), rồi mở lại app bằng quyền Administrator (bản portable).
use crate::bridge;
use crate::elevate::{self, Failure};
use mw_core::health::Fragmentation;
use mw_core::ipc::{DriveLetter, cmd};
use mw_core::log;
use mw_win::{hardware, sys};

pub const ARG: &str = "--fragmentation";

/// Đo ổ này. Người dùng không cho quyền Administrator thì mã là [`Fragmentation::ACCESS_DENIED`].
pub fn measure(drive: char) -> Fragmentation {
    let request = DriveLetter { drive };
    let result = if sys::is_elevated() {
        Ok(hardware::fragmentation(drive))
    } else if bridge::service_ok(cmd::PING, ()).ok {
        bridge::service(cmd::ANALYZE_FRAGMENTATION, &request).map_err(Failure::Error)
    } else {
        elevate::call(ARG, &request)
    };
    result.unwrap_or_else(|e| match e {
        Failure::Cancelled => Fragmentation::failed(Fragmentation::ACCESS_DENIED),
        Failure::Error(e) => {
            log::error("fragmentation", format!("{drive}: {e}"));
            Fragmentation::failed(Fragmentation::UNKNOWN)
        }
    })
}

/// `--fragmentation <file yêu cầu> <file kết quả>`: đo rồi thoát, không hiện cửa sổ.
pub fn helper(files: &[String]) -> i32 {
    elevate::serve(files, |r: DriveLetter| Ok(hardware::fragmentation(r.drive)))
}
