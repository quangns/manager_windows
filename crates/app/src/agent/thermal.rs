//! Nhiệt độ CPU/GPU, chỉ đọc khi có nơi hỏi: GPU đọc thẳng từ driver, CPU qua dịch vụ nền (cần quyền cao) hoặc vùng nhiệt ACPI.
use crate::bridge::{self, Thermal as Reading};
use mw_core::ipc::cmd;
use mw_core::thermal::ThermalSnapshot;
use mw_core::util::{now, round1};
use mw_win::{sensors, sys};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Thermal(Mutex<State>);

#[derive(Default)]
struct State {
    gpus: Option<sensors::Gpus>,
    cpu: Option<sensors::CpuSensor>,
    opened: bool,
    /// Bản portable / dịch vụ cũ không có thì 1 phút sau mới thử lại.
    service_retry: Option<Instant>,
    last: Reading,
    /// Lần đọc gần nhất đã thử vùng nhiệt ACPI.
    acpi: bool,
}

impl Thermal {
    /// Dùng lại số đo chưa quá `max_age` mili giây. `acpi`: chấp nhận số gần đúng từ vùng nhiệt ACPI khi không có cảm biến
    /// (mỗi lần hỏi là một truy vấn WMI tốn CPU, nên chỉ dùng khi người dùng đang xem).
    pub fn read(&self, max_age: i64, acpi: bool) -> Reading {
        let mut s = self.0.lock().unwrap();
        let age = (now() - s.last.snapshot.at_utc).num_milliseconds();
        if (0..max_age).contains(&age) && (s.acpi || !acpi || s.last.snapshot.cpu_c.is_some()) {
            return s.last.clone();
        }
        let mut out = ThermalSnapshot { gpus: s.gpus.get_or_insert_default().read(), at_utc: now(), ..Default::default() };
        if sys::is_elevated() && !s.opened {
            (s.opened, s.cpu) = (true, sensors::CpuSensor::open());
        }
        if let Some((c, max)) = s.cpu.as_ref().and_then(|c| c.read()) {
            (out.cpu_c, out.cpu_max_core_c, out.cpu_source) = (Some(round1(c)), max.map(round1), Some("sensor".into()));
        } else if s.service_retry.is_none_or(|t| Instant::now() >= t) {
            match bridge::service::<ThermalSnapshot>(cmd::GET_TEMPERATURES, ()) {
                Ok(r) if r.cpu_c.is_some() => (out.cpu_c, out.cpu_max_core_c, out.cpu_source) = (r.cpu_c, r.cpu_max_core_c, Some("sensor".into())),
                Ok(_) => {}
                Err(_) => s.service_retry = Some(Instant::now() + Duration::from_secs(60)),
            }
        }
        let mut needs_pawnio = false;
        if out.cpu_c.is_none() {
            needs_pawnio = !sensors::pawnio_installed();
            if acpi && let Some(c) = sensors::acpi_cpu() {
                (out.cpu_c, out.cpu_source) = (Some(round1(c)), Some("acpi".into()));
            }
        }
        s.acpi = acpi;
        s.last = Reading { snapshot: out, needs_pawnio };
        s.last.clone()
    }

    /// Thôi đọc: nhả driver để card rời của laptop được ngủ.
    pub fn release(&self) {
        let mut s = self.0.lock().unwrap();
        s.gpus = None;
    }
}
