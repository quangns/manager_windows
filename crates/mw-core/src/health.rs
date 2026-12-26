//! Chấm điểm sức khỏe máy từ số liệu thật: pin chai, ổ cứng báo lỗi/mòn/nóng, màn hình xanh, tắt máy đột ngột,
//! lỗi phần cứng, ổ C đầy, RAM, thời gian chạy liên tục, số app khởi động cùng Windows.
//! Điểm bắt đầu từ 100, mỗi vấn đề trừ một số điểm; không có số liệu thì không trừ (không đoán).
use crate::thermal::{self, ThermalSnapshot};
use serde::{Deserialize, Serialize};

/// Pin laptop. Dung lượng tính bằng mWh; None = máy không cho đọc.
#[derive(Clone, Debug, Default)]
pub struct BatteryReport {
    pub present: bool,
    pub name: Option<String>,
    pub chemistry: Option<String>,
    pub charge_percent: Option<i32>,
    pub on_ac: Option<bool>,
    pub charging: Option<bool>,
    pub design_mwh: Option<i64>,
    pub full_mwh: Option<i64>,
    pub cycles: Option<i32>,
    pub estimated_minutes: Option<i32>,
}

impl BatteryReport {
    /// % dung lượng còn lại so với lúc mới (độ chai ngược lại).
    pub fn health_percent(&self) -> Option<f64> {
        let (d, f) = (self.design_mwh.filter(|x| *x > 0)?, self.full_mwh.filter(|x| *x > 0)?);
        Some((f as f64 * 100.0 / d as f64).min(100.0))
    }
}

/// Chỉ số độ bền ổ (SMART qua MSFT_StorageReliabilityCounter). Đọc được cần quyền admin.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct DiskReliability {
    pub device_id: String,
    pub temperature_c: Option<i32>,
    pub temperature_max_c: Option<i32>,
    pub wear_percent: Option<i32>,
    pub power_on_hours: Option<i64>,
    pub read_errors_uncorrected: Option<i64>,
    pub write_errors_uncorrected: Option<i64>,
}

/// Độ phân mảnh file của một ổ (Win32_Volume.DefragAnalysis). `code` khác 0 là không đo được, xem [`Fragmentation::OK`].
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Fragmentation {
    pub code: u32,
    /// % dung lượng bị phân mảnh, cùng con số `defrag /A` báo (tài liệu của Microsoft ghi là % số file nhưng không phải).
    pub percent: i32,
    pub fragmented_files: i64,
    pub files: i64,
}

impl Fragmentation {
    pub const OK: u32 = 0;
    pub const ACCESS_DENIED: u32 = 1;
    pub const NOT_SUPPORTED: u32 = 2;
    pub const DIRTY: u32 = 3;
    pub const BUSY: u32 = 8;
    pub const UNKNOWN: u32 = 11;

    pub fn failed(code: u32) -> Self {
        Fragmentation { code, ..Default::default() }
    }

    /// Lời khuyên theo loại ổ: ssd (không cần chống phân mảnh) | low | high | maybe (cao nhưng không rõ loại ổ).
    /// Ngưỡng 10% là ngưỡng của Windows.
    pub fn advice(&self, media: &str) -> &'static str {
        match media {
            "SSD" => "ssd",
            _ if self.percent <= 10 => "low",
            "HDD" => "high",
            _ => "maybe",
        }
    }
}

/// Một ổ vật lý. media: SSD | HDD | Unknown. health: Healthy | Warning | Unhealthy | Unknown.
#[derive(Clone, Debug, Default)]
pub struct DiskReport {
    pub device_id: String,
    pub name: String,
    pub media: String,
    pub bus: String,
    pub size: i64,
    pub health: String,
    pub volumes: String,
    pub system: bool,
    pub reliability: Option<DiskReliability>,
}

/// Sự kiện bất thường trong nhật ký Windows (System) trong `days` ngày gần nhất.
#[derive(Clone, Debug, Default)]
pub struct SystemEvents {
    pub days: i32,
    pub blue_screens: i32,
    pub unexpected_shutdowns: i32,
    pub hardware_errors: i32,
    pub disk_errors: i32,
    pub readable: bool,
}

/// Tình trạng tải hiện tại của máy.
#[derive(Clone, Debug, Default)]
pub struct Performance {
    pub cpu: f64,
    pub ram_total: i64,
    pub ram_free: i64,
    pub uptime_seconds: i64,
    pub processes: i32,
    pub startup_apps: i32,
    pub system_free_percent: f64,
    pub system_free: i64,
}

impl Performance {
    pub fn ram_used_percent(&self) -> f64 {
        if self.ram_total > 0 { 100.0 * (self.ram_total - self.ram_free) as f64 / self.ram_total as f64 } else { 0.0 }
    }
}

#[derive(Clone, Debug, Default)]
pub struct HealthInput {
    pub battery: BatteryReport,
    pub disks: Vec<DiskReport>,
    pub events: SystemEvents,
    pub performance: Performance,
    pub thermal: Option<ThermalSnapshot>,
}

/// Mức của một nhận xét, nặng nhất trước.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Lv {
    Critical,
    Warn,
    Info,
    Ok,
}

/// Một nhận xét. `key` là khoá chuỗi giao diện (Health_F_*), `args` điền vào chuỗi; `tab` là tab nên mở để xử lý.
#[derive(Clone, Debug)]
pub struct Finding {
    pub category: &'static str,
    pub level: Lv,
    pub key: &'static str,
    pub args: Vec<(&'static str, String)>,
    /// Số điểm bị trừ.
    pub penalty: i32,
    pub tab: Option<&'static str>,
}

#[derive(Clone, Debug)]
pub struct HealthResult {
    pub score: i32,
    /// good | fair | poor
    pub grade: &'static str,
    pub findings: Vec<Finding>,
}

pub fn evaluate(i: &HealthInput) -> HealthResult {
    let mut f = vec![];
    battery(&i.battery, &mut f);
    for d in &i.disks {
        disk(d, &mut f);
    }
    events(&i.events, &mut f);
    performance(&i.performance, &i.disks, &mut f);
    if let Some(t) = &i.thermal {
        heat(t, &mut f);
    }
    let score = (100 - f.iter().map(|x| x.penalty).sum::<i32>()).clamp(0, 100);
    // Còn vấn đề nghiêm trọng thì không xếp "tốt" dù điểm cao.
    let critical = f.iter().any(|x| x.level == Lv::Critical);
    let grade = if score >= 85 && !critical { "good" } else if score >= 60 { "fair" } else { "poor" };
    f.sort_by(|a, b| a.level.cmp(&b.level).then(b.penalty.cmp(&a.penalty)));
    HealthResult { score, grade, findings: f }
}

type Args = Vec<(&'static str, String)>;

fn add(f: &mut Vec<Finding>, category: &'static str, level: Lv, key: &'static str, args: Args, penalty: i32) {
    f.push(Finding { category, level, key, args, penalty, tab: None });
}

fn battery(b: &BatteryReport, f: &mut Vec<Finding>) {
    if !b.present {
        return;
    }
    if let Some(h) = b.health_percent() {
        let pct = vec![("pct", h.round().to_string())];
        if h < 50.0 {
            add(f, "battery", Lv::Critical, "Health_F_BatteryBad", pct, 15);
        } else if h < 70.0 {
            add(f, "battery", Lv::Warn, "Health_F_BatteryWorn", pct, 8);
        } else {
            add(f, "battery", Lv::Ok, "Health_F_BatteryOk", pct, 0);
        }
    }
    if let Some(c) = b.cycles.filter(|c| *c > 800) {
        add(f, "battery", Lv::Warn, "Health_F_BatteryCycles", vec![("cycles", c.to_string())], 3);
    }
}

fn disk(d: &DiskReport, f: &mut Vec<Finding>) {
    let args = |extra: Option<(&'static str, String)>| std::iter::once(("disk", d.name.clone())).chain(extra).collect::<Args>();
    match d.health.as_str() {
        "Unhealthy" => add(f, "disk", Lv::Critical, "Health_F_DiskUnhealthy", args(None), 30),
        "Warning" => add(f, "disk", Lv::Critical, "Health_F_DiskWarning", args(None), 20),
        _ => {}
    }
    let Some(r) = &d.reliability else { return };
    if let Some(w) = r.wear_percent {
        let a = args(Some(("pct", w.to_string())));
        if w >= 90 {
            add(f, "disk", Lv::Critical, "Health_F_DiskWorn", a, 20);
        } else if w >= 70 {
            add(f, "disk", Lv::Warn, "Health_F_DiskWearing", a, 8);
        }
    }
    if let Some(t) = r.temperature_c.filter(|t| *t > 0) {
        // HDD chịu nhiệt kém hơn SSD/NVMe.
        let (hot, very_hot) = if d.media == "HDD" { (50, 60) } else { (65, 75) };
        let a = args(Some(("temp", t.to_string())));
        if t >= very_hot {
            add(f, "disk", Lv::Critical, "Health_F_DiskHot", a, 10);
        } else if t >= hot {
            add(f, "disk", Lv::Warn, "Health_F_DiskWarm", a, 4);
        }
    }
    let errors = r.read_errors_uncorrected.unwrap_or(0) + r.write_errors_uncorrected.unwrap_or(0);
    if errors > 0 {
        add(f, "disk", Lv::Warn, "Health_F_DiskErrors", args(Some(("count", errors.to_string()))), 10);
    }
}

fn events(e: &SystemEvents, f: &mut Vec<Finding>) {
    if !e.readable {
        return;
    }
    let args = |n: i32| vec![("count", n.to_string()), ("days", e.days.to_string())];
    if e.blue_screens > 0 {
        let many = e.blue_screens >= 3;
        add(f, "stability", if many { Lv::Critical } else { Lv::Warn }, "Health_F_Bsod", args(e.blue_screens), if many { 20 } else { 10 });
    }
    // Một vài lần mất điện / giữ nút nguồn là bình thường.
    if e.unexpected_shutdowns > 2 {
        add(f, "stability", Lv::Warn, "Health_F_Shutdowns", args(e.unexpected_shutdowns), 5);
    }
    if e.hardware_errors > 0 {
        add(f, "stability", Lv::Warn, "Health_F_Whea", args(e.hardware_errors), 10);
    }
    if e.disk_errors > 0 {
        add(f, "stability", Lv::Warn, "Health_F_DiskEvents", args(e.disk_errors), 10);
    }
}

fn performance(p: &Performance, disks: &[DiskReport], f: &mut Vec<Finding>) {
    const C: &str = "performance";
    if p.system_free > 0 || p.system_free_percent > 0.0 {
        let pct = vec![("pct", p.system_free_percent.round().to_string())];
        if p.system_free_percent < 10.0 {
            f.push(Finding { category: C, level: Lv::Critical, key: "Health_F_CFull", args: pct, penalty: 10, tab: Some("cleanup") });
        } else if p.system_free_percent < 15.0 {
            f.push(Finding { category: C, level: Lv::Warn, key: "Health_F_CLow", args: pct, penalty: 5, tab: Some("cleanup") });
        }
    }
    let gb = p.ram_total as f64 / (1u64 << 30) as f64;
    if p.ram_total > 0 && gb < 7.5 {
        add(f, C, Lv::Info, "Health_F_RamSmall", vec![("gb", gb.round().to_string())], 5);
    }
    let used = p.ram_used_percent();
    if used >= 90.0 {
        f.push(Finding { category: C, level: Lv::Warn, key: "Health_F_RamHigh", args: vec![("pct", used.round().to_string())], penalty: 5, tab: Some("processes") });
    }
    let days = p.uptime_seconds / 86400;
    if days >= 7 {
        add(f, C, Lv::Info, "Health_F_Uptime", vec![("days", days.to_string())], 3);
    }
    if p.startup_apps > 15 {
        add(f, C, Lv::Info, "Health_F_Startup", vec![("count", p.startup_apps.to_string())], 3);
    }
    if disks.iter().find(|d| d.system).is_some_and(|d| d.media == "HDD") {
        add(f, C, Lv::Info, "Health_F_SystemHdd", vec![], 5);
    }
}

fn heat(t: &ThermalSnapshot, f: &mut Vec<Finding>) {
    let mut hot = |level, keys: (&'static str, &'static str), args| match level {
        Lv::Critical => add(f, "temperature", level, keys.0, args, 10),
        Lv::Warn => add(f, "temperature", level, keys.1, args, 4),
        _ => {}
    };
    // ACPI chỉ gần đúng (có máy báo cố định 27,8 °C) nên không chấm điểm theo nó.
    if let Some(c) = t.cpu_c.filter(|_| t.cpu_source.as_deref() == Some("sensor")) {
        hot(thermal::cpu_level(c), ("Health_F_CpuHot", "Health_F_CpuWarm"), vec![("temp", c.round().to_string())]);
    }
    for g in &t.gpus {
        if let Some(c) = g.main_c() {
            hot(thermal::gpu_level(c), ("Health_F_GpuHot", "Health_F_GpuWarm"), vec![("gpu", g.name.clone()), ("temp", c.round().to_string())]);
        }
    }
}

/// Đánh giá tốc độ đọc tuần tự (MB/s): slow (kiểu HDD) | sata (SSD SATA) | fast (NVMe).
pub fn rate_disk_speed(read_mbps: f64) -> &'static str {
    if read_mbps < 200.0 { "slow" } else if read_mbps < 1000.0 { "sata" } else { "fast" }
}
