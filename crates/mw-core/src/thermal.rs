//! Nhiệt độ CPU/GPU: cách chọn cảm biến đại diện, ngưỡng, và app làm nóng máy.
use crate::Utc;
use crate::health::Lv;
use crate::processes::ProcessSample;
use crate::util::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Nhiệt độ một card đồ hoạ (°C); None = card không báo cảm biến đó.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct GpuTemp {
    pub name: String,
    pub core_c: Option<f64>,
    pub hot_spot_c: Option<f64>,
    pub memory_c: Option<f64>,
}

impl GpuTemp {
    /// Số đại diện để so ngưỡng: nhân GPU (hot spot thường cao hơn 10–20 °C nên không dùng).
    pub fn main_c(&self) -> Option<f64> {
        self.core_c.or(self.hot_spot_c)
    }
}

/// `cpu_source`: "sensor" (cảm biến trong CPU, chính xác) | "acpi" (vùng nhiệt của bo mạch, chỉ gần đúng) | None.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct ThermalSnapshot {
    pub cpu_c: Option<f64>,
    pub cpu_max_core_c: Option<f64>,
    pub cpu_source: Option<String>,
    pub gpus: Vec<GpuTemp>,
    pub at_utc: Utc,
}

impl ThermalSnapshot {
    pub fn gpu_max(&self) -> Option<f64> {
        self.gpus.iter().filter_map(GpuTemp::main_c).reduce(f64::max)
    }
}

/// Một app (gộp các tiến trình cùng tên) đang dùng CPU/GPU, để chỉ ra cái gì làm nóng máy.
#[derive(Clone, Debug, PartialEq)]
pub struct HeatSource {
    pub name: String,
    pub processes: usize,
    pub cpu: f64,
    pub gpu: f64,
}

/// Ngưỡng CPU: máy hiện nay chạy 85–95 °C khi tải nặng vẫn trong giới hạn, nhưng kéo dài thì tự hạ xung;
/// từ 95 °C là sát ngưỡng tự ngắt (TjMax ~100 °C).
pub fn cpu_level(c: f64) -> Lv {
    if c >= 95.0 { Lv::Critical } else if c >= 85.0 { Lv::Warn } else { Lv::Ok }
}

/// Ngưỡng GPU (nhân): NVIDIA/AMD hạ xung quanh 83–90 °C.
pub fn gpu_level(c: f64) -> Lv {
    if c >= 90.0 { Lv::Critical } else if c >= 83.0 { Lv::Warn } else { Lv::Ok }
}

/// Số vô lý (≤ 0 hoặc ≥ 125 °C): cảm biến chưa sẵn sàng / lỗi đọc.
pub fn plausible(c: f64) -> bool {
    c > 0.0 && c < 125.0
}

/// App ngốn CPU/GPU nhất: % GPU lấy engine bận nhất của từng tiến trình (như Task Manager) rồi lấy tiến trình cao nhất.
pub fn top_heat_sources(ps: &[ProcessSample], gpu: &HashMap<u32, f64>, count: usize) -> Vec<HeatSource> {
    let mut m: HashMap<String, HeatSource> = HashMap::new();
    for p in ps.iter().filter(|p| p.pid > 0 && !eq_ci(&p.name, "Idle")) {
        let h = m.entry(p.name.to_lowercase()).or_insert_with(|| HeatSource { name: p.name.clone(), processes: 0, cpu: 0.0, gpu: 0.0 });
        h.processes += 1;
        h.cpu = (h.cpu + p.cpu).min(100.0);
        h.gpu = h.gpu.max(gpu.get(&p.pid).copied().unwrap_or(0.0)).min(100.0);
    }
    let mut v: Vec<_> = m.into_values().filter(|h| h.cpu + h.gpu >= 1.0).collect();
    v.sort_by(|a, b| (b.cpu + b.gpu).total_cmp(&(a.cpu + a.gpu)));
    v.truncate(count);
    v
}
