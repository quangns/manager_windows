//! Thống kê thời gian dùng app.
use crate::Utc;
use crate::util::*;
use chrono::TimeDelta;

#[derive(Clone, Debug, PartialEq)]
pub struct UsageSession {
    pub exe: String,
    pub start: Utc,
    pub end: Utc,
}

/// Gom các lần lấy mẫu "cửa sổ đang dùng" (mỗi vài giây) thành phiên sử dụng liên tục.
/// Khi người dùng rảnh (không chạm phím/chuột quá ngưỡng) thì đóng phiên, không cộng giờ.
pub struct UsageAggregator {
    interval: TimeDelta,
    open: Option<UsageSession>,
    closed: Vec<UsageSession>,
}

impl UsageAggregator {
    pub fn new(seconds: i64) -> Self {
        UsageAggregator { interval: TimeDelta::seconds(seconds), open: None, closed: vec![] }
    }

    pub fn sample(&mut self, at: Utc, exe: Option<&str>, idle: bool) {
        let Some(exe) = exe.filter(|_| !idle) else { return self.close() };
        // Mất mẫu quá lâu (máy ngủ, app bị treo) → coi như phiên cũ đã kết thúc ở mẫu cuối.
        if self.open.as_ref().is_some_and(|s| !eq_ci(&s.exe, exe) || at - s.end > self.interval * 3) {
            self.close();
        }
        self.open.get_or_insert_with(|| UsageSession { exe: exe.into(), start: at, end: at }).end = at;
    }

    /// Đóng phiên hiện tại (vd. khi thoát app). Mẫu cuối đại diện cho một khoảng lấy mẫu.
    pub fn close(&mut self) {
        if let Some(mut s) = self.open.take() {
            s.end += self.interval;
            self.closed.push(s);
        }
    }

    /// Lấy ra các phiên đã đóng để ghi xuống DB.
    pub fn drain(&mut self) -> Vec<UsageSession> {
        std::mem::take(&mut self.closed)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppUsage {
    pub exe: String,
    pub seconds: f64,
    pub launches: i64,
    pub sessions: i64,
}

impl AppUsage {
    pub fn name(&self) -> &str {
        exe_name(&self.exe)
    }
}

/// Tên process từ đường dẫn exe (C:\x\EXCEL.EXE → EXCEL).
pub fn exe_name(path: &str) -> &str {
    strip_exe(file_name(path))
}
