//! Đoán vì sao máy lag từ số liệu tức thời: tài nguyên nào quá tải, app nào dùng nó nhiều nhất.
use crate::processes::AppGroup;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LagResource {
    Cpu,
    Disk,
    Memory,
}

#[derive(Clone, Debug)]
pub struct LagCause {
    pub resource: LagResource,
    pub percent: f64,
    pub top: Vec<AppGroup>,
    /// Tên ổ đang bận nhất (vd. "C:").
    pub detail: Option<String>,
    /// CPU: phần % không gắn được với tiến trình nào (ngắt phần cứng, driver).
    pub unattributed: f64,
}

pub fn analyze(cpu: f64, disk_busy: f64, ram_used: f64, groups: &[AppGroup], disk_name: Option<&str>) -> Vec<LagCause> {
    let top = |min: f64, key: &dyn Fn(&AppGroup) -> f64| {
        let mut v: Vec<&AppGroup> = groups.iter().filter(|g| key(g) >= min).collect();
        v.sort_by(|a, b| key(b).total_cmp(&key(a)));
        v.into_iter().take(3).cloned().collect::<Vec<_>>()
    };
    let mut causes = vec![];
    let mut add = |resource, percent, top, detail, unattributed| causes.push(LagCause { resource, percent, top, detail, unattributed });
    if disk_busy >= 80.0 {
        add(LagResource::Disk, disk_busy, top(1024.0, &|g| g.io), disk_name.map(String::from), 0.0);
    }
    if cpu >= 85.0 {
        let other = cpu - groups.iter().map(|g| g.cpu).sum::<f64>();
        add(LagResource::Cpu, cpu, top(0.5, &|g| g.cpu), None, if other >= 15.0 { other } else { 0.0 });
    }
    if ram_used >= 90.0 {
        add(LagResource::Memory, ram_used, top(0.0, &|g| g.ram as f64), None, 0.0);
    }
    // Tài nguyên quá tải nặng nhất lên đầu.
    causes.sort_by(|a, b| b.percent.total_cmp(&a.percent));
    causes
}
