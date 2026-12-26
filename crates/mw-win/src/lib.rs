//! Phần gọi Windows của Manager Windows: tiến trình, cửa sổ, ổ đĩa, cảm biến, phần cứng, pipe, chính sách trình duyệt.
#![cfg(windows)]
pub mod audio;
pub mod desktop;
pub mod disk_speed;
pub mod files;
pub mod hardware;
pub mod instance;
pub mod meters;
pub mod pipe;
pub mod policies;
pub mod priority;
pub mod process;
pub mod reg;
pub mod sensors;
pub mod sys;
pub mod wmi;

pub use windows;
pub use windows::core::{Error, Result};
use windows::Win32::Foundation::{FILETIME, HANDLE};
use windows::core::{Owned, PCWSTR};

/// Chuỗi UTF-16 kết thúc bằng NUL để truyền cho Win32.
pub struct Wide(Vec<u16>);

impl Wide {
    pub fn new(s: impl AsRef<std::ffi::OsStr>) -> Self {
        use std::os::windows::ffi::OsStrExt;
        Wide(s.as_ref().encode_wide().chain([0]).collect())
    }
    /// Kết thúc bằng hai NUL (danh sách đường dẫn của Shell).
    pub fn double(s: &str) -> Self {
        Wide(s.encode_utf16().chain([0, 0]).collect())
    }
    pub fn p(&self) -> PCWSTR {
        PCWSTR(self.0.as_ptr())
    }
    pub fn slice(&self) -> &[u16] {
        &self.0
    }
}

/// Chuỗi trong bộ đệm UTF-16, dừng ở NUL đầu tiên.
pub fn text(buf: &[u16]) -> String {
    String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(buf.len())])
}

pub type Handle = Owned<HANDLE>;

/// Handle tự đóng khi hết dùng.
pub fn own(h: HANDLE) -> Handle {
    unsafe { Owned::new(h) }
}

/// Số tick 100 ns từ 1601 (FILETIME) sang giờ UTC.
pub fn from_filetime(ticks: i64) -> Option<mw_core::Utc> {
    let unix = ticks - 116_444_736_000_000_000;
    (ticks > 0).then(|| chrono::DateTime::from_timestamp(unix.div_euclid(10_000_000), (unix.rem_euclid(10_000_000) * 100) as u32))?
}

fn ticks(f: FILETIME) -> i64 {
    ((f.dwHighDateTime as i64) << 32) | f.dwLowDateTime as i64
}

/// Lỗi Win32 thành lỗi I/O có mô tả theo ngôn ngữ của Windows.
pub fn io(e: Error) -> std::io::Error {
    std::io::Error::other(e.message())
}

/// Ghi lỗi của việc phụ (không ảnh hưởng luồng chính).
pub fn log_status(area: &str, r: Result<()>) {
    if let Err(e) = r {
        mw_core::log::error(area, e.message());
    }
}
