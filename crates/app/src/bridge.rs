//! Kênh giữa cửa sổ và phần chạy ngầm: cửa sổ hỏi trạng thái, nhờ làm những việc chỉ phần chạy ngầm giữ được
//! (app đang ngủ, phím tắt, mini monitor, chụp màn hình).
use mw_core::Utc;
use mw_core::hibernation::Verdict;
use mw_core::ipc::{Request, Response};
use mw_core::thermal::ThermalSnapshot;
use mw_core::{ipc, leftovers::LeftoverGroup};
use mw_win::{pipe, sys};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Duration;

pub mod cmd {
    /// Trạng thái chung, trả [`super::Status`].
    pub const STATUS: &str = "status";
    /// Lý do cửa sổ vừa được gọi lên, trả [`super::Navigate`].
    pub const NAVIGATE: &str = "navigate";
    /// File cấu hình vừa được cửa sổ sửa.
    pub const RELOAD: &str = "reload";
    /// Ghi ngay thống kê dùng app xuống đĩa.
    pub const FLUSH_USAGE: &str = "flush-usage";
    pub const THERMAL: &str = "thermal";
    pub const LEFTOVERS: &str = "leftovers";
    pub const SLEEP: &str = "sleep";
    /// Tên app, hoặc rỗng = đánh thức tất cả.
    pub const WAKE: &str = "wake";
    /// Chụp màn hình: "region" | "full".
    pub const CAPTURE: &str = "capture";
    /// Bật/tắt mini monitor.
    pub const OVERLAY: &str = "overlay";
    /// Đang gõ phím tắt mới: tạm nhả mọi phím tắt.
    pub const HOTKEYS_PAUSED: &str = "hotkeys-paused";
    /// Thông báo nhỏ ở góc màn hình.
    pub const TOAST: &str = "toast";
    /// Khởi động lại app (vừa đổi nơi lưu dữ liệu).
    pub const RESTART: &str = "restart";
    /// Mở cửa sổ ở một tab: exe được mở lần nữa với `--tab`.
    pub const OPEN: &str = "open";
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Sleeping {
    pub name: String,
    pub processes: usize,
    pub since: Utc,
    pub ram: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SleepCandidate {
    pub name: String,
    pub path: Option<String>,
    pub verdict: Verdict,
    pub ram: i64,
    pub processes: usize,
    pub idle_seconds: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Excel {
    pub running: bool,
    pub heavy: bool,
    pub file: Option<String>,
    pub file_bytes: Option<i64>,
    pub ram: i64,
    pub cpu: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Managed {
    pub pid: u32,
    pub name: String,
    pub original: mw_core::priority::Level,
    pub applied: mw_core::priority::Level,
    pub reason: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    /// Tiến trình chạy ngầm, để cửa sổ cho phép nó hiện lên trước.
    pub pid: u32,
    pub asleep: Vec<Sleeping>,
    pub candidates: Vec<SleepCandidate>,
    pub excel: Excel,
    pub managed: Vec<Managed>,
    pub overloading: Vec<String>,
    pub overlay: bool,
    /// Tên phím tắt → lỗi (rỗng = đăng ký được).
    pub hotkeys: HashMap<String, String>,
}

/// Việc cần làm khi cửa sổ được gọi lên.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Navigate {
    pub tab: Option<String>,
    /// Đóng cửa sổ (app đang thoát).
    pub quit: bool,
    /// Phân tích file Excel này.
    pub excel: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Thermal {
    pub snapshot: ThermalSnapshot,
    /// Không có cảm biến CPU và có thể do chưa cài PawnIO.
    pub needs_pawnio: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Leftover {
    pub name: String,
    pub path: Option<String>,
    pub reasons: u8,
    pub pids: Vec<u32>,
    pub ram: i64,
    pub oldest: Option<Utc>,
}

impl From<LeftoverGroup> for Leftover {
    fn from(g: LeftoverGroup) -> Self {
        Leftover { name: g.name, path: g.path, reasons: g.reasons, pids: g.pids, ram: g.ram, oldest: g.oldest }
    }
}

/// Mỗi phiên đăng nhập một kênh riêng.
pub fn pipe_name() -> String {
    format!(r"\\.\pipe\ManagerWindows.App.{}", sys::session())
}

/// Chỉ chính người dùng này (và SYSTEM) nói chuyện được.
pub fn pipe_acl() -> String {
    format!("D:P(A;;FA;;;SY)(A;;FA;;;{})", sys::user_sid().unwrap_or_else(|_| "BA".into()))
}

/// Gọi phần chạy ngầm.
pub fn ask<T: DeserializeOwned>(command: &str, payload: impl Serialize) -> Result<T, String> {
    pipe::call(&pipe_name(), &Request::new(command, payload), Duration::from_secs(20), "Phần chạy ngầm chưa chạy").into_result()
}

pub fn tell(command: &str, payload: impl Serialize) -> bool {
    pipe::call(&pipe_name(), &Request::new(command, payload), Duration::from_secs(20), "Phần chạy ngầm chưa chạy").ok
}

/// Gọi dịch vụ nền.
pub fn service<T: DeserializeOwned>(command: &str, payload: impl Serialize) -> Result<T, String> {
    pipe::call_service(&Request::new(command, payload)).into_result()
}

pub fn service_ok(command: &str, payload: impl Serialize) -> Response {
    pipe::call_service(&Request::new(command, payload))
}

/// Đóng tiến trình; không đủ quyền thì nhờ dịch vụ nền.
pub fn kill(pid: u32) -> bool {
    mw_win::process::kill(pid).is_ok() || service_ok(ipc::cmd::KILL_PROCESS, ipc::Pid { pid }).ok
}
