//! Giao tiếp app (quyền user) ↔ dịch vụ (quyền SYSTEM) và cửa sổ ↔ phần chạy ngầm qua named pipe, mỗi dòng là một JSON.
//! Danh sách lệnh cố định, KHÔNG có lệnh nhận đường dẫn tuỳ ý để xoá → không leo thang quyền được qua dịch vụ.
use crate::priority::Level;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};

/// Lệnh của dịch vụ nền.
pub mod cmd {
    pub const PING: &str = "ping";
    /// Chạy thử luật dọn hệ thống: trả về dung lượng ước tính theo từng luật.
    pub const PREVIEW_SYSTEM_CLEANUP: &str = "preview-system-cleanup";
    /// Dọn theo danh sách id luật Scope=System (dịch vụ tự đọc luật nhúng sẵn/thư mục cài đặt).
    pub const RUN_SYSTEM_CLEANUP: &str = "run-system-cleanup";
    /// Đổi ưu tiên tiến trình mà app không đủ quyền (tiến trình chạy admin).
    pub const SET_PRIORITY: &str = "set-priority";
    /// Số lần mở app trong khoảng thời gian.
    pub const GET_LAUNCH_COUNTS: &str = "get-launch-counts";
    /// Giải phóng RAM của mọi tiến trình trong phiên người gọi + xả bộ nhớ standby.
    pub const TRIM_MEMORY: &str = "trim-memory";
    /// Đóng tiến trình mà app không đủ quyền. Chỉ trong phiên người gọi.
    pub const KILL_PROCESS: &str = "kill-process";
    /// Bật/tắt ngủ đông tab bằng chính sách HKLM; không đè chính sách quản trị viên đã đặt.
    pub const SET_BROWSER_TAB_SLEEP: &str = "set-browser-tab-sleep";
    /// Chỉ số SMART của ổ: chỉ đọc, cần quyền admin.
    pub const GET_DISK_RELIABILITY: &str = "get-disk-reliability";
    /// Đo độ phân mảnh của một ổ: chỉ đọc, cần quyền admin, ổ HDD lớn có thể mất nhiều phút.
    pub const ANALYZE_FRAGMENTATION: &str = "analyze-fragmentation";
    /// Nhiệt độ CPU (cần quyền admin + driver PawnIO). Chỉ đọc.
    pub const GET_TEMPERATURES: &str = "get-temperatures";
}

pub const SERVICE_PIPE: &str = r"\\.\pipe\ManagerWindows.Service.v1";
pub const MAX_MESSAGE: usize = 64 * 1024;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Request {
    pub command: String,
    pub payload: Option<Value>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Response {
    pub ok: bool,
    pub error: Option<String>,
    pub data: Option<Value>,
}

impl Response {
    pub fn success(data: impl Serialize) -> Self {
        Response { ok: true, error: None, data: serde_json::to_value(data).ok().filter(|v| !v.is_null()) }
    }
    pub fn fail(e: impl Into<String>) -> Self {
        Response { ok: false, error: Some(e.into()), data: None }
    }
    pub fn into_result<T: DeserializeOwned>(self) -> Result<T, String> {
        if !self.ok {
            return Err(self.error.unwrap_or_default());
        }
        serde_json::from_value(self.data.unwrap_or(Value::Null)).map_err(|e| e.to_string())
    }
}

impl Request {
    pub fn new(command: &str, payload: impl Serialize) -> Self {
        Request { command: command.into(), payload: serde_json::to_value(payload).ok().filter(|v| !v.is_null()) }
    }
    pub fn payload<T: DeserializeOwned>(&self) -> Result<T, String> {
        serde_json::from_value(self.payload.clone().ok_or("Thiếu dữ liệu")?).map_err(|_| "JSON không hợp lệ".into())
    }
}

/// Đọc một dòng, tối đa `max` byte.
fn read_line(r: impl Read, max: usize) -> Result<String, String> {
    let mut buf = vec![];
    BufReader::new(r.take(max as u64 + 1)).read_until(b'\n', &mut buf).map_err(|e| e.to_string())?;
    if buf.len() > max {
        return Err("Yêu cầu quá dài".into());
    }
    String::from_utf8(buf).map(|s| s.trim().to_string()).map_err(|_| "JSON không hợp lệ".into())
}

/// Phía gọi: gửi một yêu cầu, đọc một trả lời.
pub fn call(mut stream: impl Read + Write, req: &Request) -> Response {
    let send = || -> Result<Response, String> {
        let mut line = serde_json::to_string(req).map_err(|e| e.to_string())?;
        line.push('\n');
        stream.write_all(line.as_bytes()).and_then(|()| stream.flush()).map_err(|e| e.to_string())?;
        let line = read_line(&mut stream, 16 << 20)?;
        if line.is_empty() {
            return Err("Service đóng kết nối".into());
        }
        serde_json::from_str(&line).map_err(|e| e.to_string())
    };
    let mut send = send;
    send().unwrap_or_else(Response::fail)
}

/// Phía phục vụ: xử lý một kết nối (đọc 1 dòng, gọi handler, ghi 1 dòng).
pub fn serve(mut stream: impl Read + Write, handler: impl FnOnce(Request) -> Response) {
    let resp = match read_line(&mut stream, MAX_MESSAGE) {
        Err(e) => Response::fail(e),
        Ok(l) if l.is_empty() => Response::fail("Yêu cầu rỗng"),
        Ok(l) => serde_json::from_str(&l).map_or_else(|_| Response::fail("JSON không hợp lệ"), handler),
    };
    if let Ok(mut line) = serde_json::to_string(&resp) {
        line.push('\n');
        let _ = stream.write_all(line.as_bytes()).and_then(|()| stream.flush());
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunCleanup {
    pub rule_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleEstimate {
    pub rule_id: String,
    pub bytes: i64,
    pub files: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupDone {
    pub freed_bytes: i64,
    pub deleted: i32,
    pub failed: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetPriority {
    pub pid: u32,
    pub level: Level,
    #[serde(rename = "ecoQoS")]
    pub eco: bool,
    /// Gỡ EcoQoS app đã bật trước đó (khi trả lại mức cũ).
    #[serde(rename = "clearEcoQoS", default)]
    pub clear_eco: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchCounts {
    pub from_utc: crate::Utc,
    pub to_utc: crate::Utc,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TrimResult {
    pub trimmed: i32,
    pub failed: i32,
    pub standby_purged: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DriveLetter {
    pub drive: char,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pid {
    pub pid: u32,
}
