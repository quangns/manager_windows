//! Đồng hồ đo CPU, GPU, ổ đĩa toàn máy (giống Task Manager).
use crate::ticks;
use mw_core::tools::gpu_usage;
use std::collections::HashMap;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Performance::*;
use windows::Win32::System::Threading::GetSystemTimes;
use windows::core::{PCWSTR, w};

/// % CPU toàn máy giữa hai lần gọi.
#[derive(Default)]
pub struct CpuMeter(i64, i64);

impl CpuMeter {
    pub fn sample(&mut self) -> f64 {
        let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
        if unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.is_err() {
            return 0.0;
        }
        let (idle, total) = (ticks(idle), ticks(kernel) + ticks(user)); // kernel đã gồm idle
        let (di, dt) = (idle - self.0, total - self.1);
        let first = self.1 == 0;
        *self = CpuMeter(idle, total);
        if first || dt <= 0 { 0.0 } else { (100.0 * (dt - di) as f64 / dt as f64).clamp(0.0, 100.0) }
    }
}

/// Bộ đếm hiệu năng Windows theo tên tiếng Anh nên chạy đúng trên Windows mọi ngôn ngữ.
struct Counters {
    query: PDH_HQUERY,
    ids: Vec<PDH_HCOUNTER>,
}

unsafe impl Send for Counters {}

impl Counters {
    fn new(paths: &[PCWSTR]) -> Option<Self> {
        let mut q = PDH_HQUERY::default();
        unsafe {
            if PdhOpenQueryW(None, 0, &mut q) != 0 {
                return None;
            }
            let mut me = Counters { query: q, ids: vec![] };
            for p in paths {
                let mut c = PDH_HCOUNTER::default();
                if PdhAddEnglishCounterW(q, *p, 0, &mut c) != 0 {
                    return None;
                }
                me.ids.push(c);
            }
            PdhCollectQueryData(q);
            Some(me)
        }
    }

    fn collect(&self) -> bool {
        unsafe { PdhCollectQueryData(self.query) == 0 }
    }

    /// (tên thực thể, giá trị) của một bộ đếm.
    fn read(&self, i: usize) -> Vec<(String, f64)> {
        const FORMAT: PDH_FMT = PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000);
        let (mut size, mut count) = (0u32, 0u32);
        unsafe {
            if PdhGetFormattedCounterArrayW(self.ids[i], FORMAT, &mut size, &mut count, None) != PDH_MORE_DATA || size == 0 {
                return vec![];
            }
            let mut buf: Vec<u64> = vec![0; size as usize / 8 + 1];
            let items = buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            if PdhGetFormattedCounterArrayW(self.ids[i], FORMAT, &mut size, &mut count, Some(items)) != 0 {
                return vec![];
            }
            std::slice::from_raw_parts(items, count as usize)
                .iter()
                .filter(|x| x.FmtValue.CStatus <= 1) // VALID_DATA / NEW_DATA
                .map(|x| (x.szName.to_string().unwrap_or_default(), x.FmtValue.Anonymous.doubleValue))
                .collect()
        }
    }
}

impl Drop for Counters {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.query) };
    }
}

/// % GPU toàn máy và từng tiến trình (Windows 10 1709 trở lên). Không có bộ đếm thì trả None.
pub struct GpuMeter(Option<Counters>);

impl Default for GpuMeter {
    fn default() -> Self {
        GpuMeter(Counters::new(&[w!(r"\GPU Engine(*)\Utilization Percentage")]))
    }
}

impl GpuMeter {
    pub fn sample(&self) -> (Option<f64>, HashMap<u32, f64>) {
        match self.0.as_ref().filter(|c| c.collect()) {
            Some(c) => {
                let (total, by_pid) = gpu_usage(&c.read(0));
                (Some(total), by_pid)
            }
            None => (None, HashMap::new()),
        }
    }
}

/// Một lần đo ổ đĩa: % bận của ổ bận nhất (Active time như Task Manager) và tổng tốc độ đọc ghi.
#[derive(Clone, Debug, Default)]
pub struct DiskSample {
    pub busy: f64,
    pub busiest: Option<String>,
    pub bytes_per_sec: f64,
}

pub struct DiskMeter(Option<Counters>);

impl Default for DiskMeter {
    fn default() -> Self {
        DiskMeter(Counters::new(&[w!(r"\PhysicalDisk(*)\% Idle Time"), w!(r"\PhysicalDisk(*)\Disk Bytes/sec")]))
    }
}

impl DiskMeter {
    /// Lần đo đầu chưa có số (cần hai lần thu), trả 0.
    pub fn sample(&self) -> DiskSample {
        let mut out = DiskSample::default();
        let Some(c) = self.0.as_ref().filter(|c| c.collect()) else { return out };
        for (name, idle) in c.read(0) {
            let busy = (100.0 - idle).clamp(0.0, 100.0);
            if name != "_Total" && busy > out.busy {
                // "0 C: D:" → "C: D:"
                out.busiest = Some(name.split_once(' ').map_or(name.clone(), |(_, l)| l.into()));
                out.busy = busy;
            }
        }
        out.bytes_per_sec = c.read(1).into_iter().find(|(n, _)| n == "_Total").map_or(0.0, |x| x.1);
        out
    }
}
