//! Nhiệt độ CPU / GPU, không cần thư viện của hãng card.
//! - GPU: hỏi thẳng driver đồ hoạ (cùng nguồn với Task Manager), quyền thường đọc được, mọi hãng.
//! - CPU: cảm biến nằm trong CPU, chỉ nhân Windows đọc được nên cần quyền admin VÀ driver PawnIO đã cài (driver ký số).
//!   Thiếu một trong hai thì dùng tạm vùng nhiệt ACPI và ghi rõ là gần đúng.
use crate::{Handle, Result, instance, own, reg, sys, text, wmi};
use mw_core::thermal::{GpuTemp, plausible};
use mw_core::util::round1;
use std::arch::x86_64::__cpuid;
use std::ffi::c_void;
use windows::Wdk::Graphics::Direct3D::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::SystemInformation::GROUP_AFFINITY;
use windows::Win32::System::Threading::*;
use windows::core::w;

/// Các card đồ hoạ thật trên máy; giữ handle để đọc lại nhanh.
pub struct Gpus(Vec<(u32, String)>);

unsafe fn ask<T>(adapter: u32, kind: KMTQUERYADAPTERINFOTYPE, data: &mut T) -> bool {
    let mut q = D3DKMT_QUERYADAPTERINFO {
        hAdapter: adapter,
        Type: kind,
        pPrivateDriverData: (&raw mut *data).cast::<c_void>(),
        PrivateDriverDataSize: size_of::<T>() as u32,
    };
    unsafe { D3DKMTQueryAdapterInfo(&mut q) }.is_ok()
}

fn close(adapter: u32) {
    unsafe { _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: adapter }) };
}

impl Default for Gpus {
    fn default() -> Self {
        let mut list = [D3DKMT_ADAPTERINFO::default(); 16];
        let mut e = D3DKMT_ENUMADAPTERS2 { NumAdapters: list.len() as u32, pAdapters: list.as_mut_ptr() };
        if sys::is_wine() || unsafe { D3DKMTEnumAdapters2(&mut e) }.is_err() {
            return Gpus(vec![]);
        }
        let keep = |a: &D3DKMT_ADAPTERINFO| {
            let mut kind = 0u32;
            let mut info = D3DKMT_ADAPTERREGISTRYINFO::default();
            unsafe {
                // Bit 2: card phần mềm (Microsoft Basic Render Driver).
                let real = ask(a.hAdapter, KMTQAITYPE_ADAPTERTYPE, &mut kind) && kind & 4 == 0;
                (real && ask(a.hAdapter, KMTQAITYPE_ADAPTERREGISTRYINFO, &mut info)).then(|| (a.hAdapter, text(&info.AdapterString)))
            }
        };
        let mut out: Vec<(u32, String)> = vec![];
        for a in &list[..(e.NumAdapters as usize).min(list.len())] {
            match keep(a) {
                Some(x) => out.push(x),
                None => close(a.hAdapter),
            }
        }
        Gpus(out)
    }
}

impl Drop for Gpus {
    fn drop(&mut self) {
        self.0.iter().for_each(|(h, _)| close(*h));
    }
}

impl Gpus {
    pub fn read(&self) -> Vec<GpuTemp> {
        let mut out: Vec<GpuTemp> = vec![];
        for (h, name) in &self.0 {
            let mut p = D3DKMT_ADAPTER_PERFDATA::default();
            let c = unsafe { ask(*h, KMTQAITYPE_ADAPTERPERFDATA, &mut p) }.then_some(p.Temperature as f64 / 10.0); // phần mười °C
            if let Some(c) = c.filter(|c| plausible(*c)) {
                out.push(GpuTemp { name: name.clone(), core_c: Some(round1(c)), ..Default::default() });
            }
        }
        out
    }
}

/// Driver PawnIO đã cài chưa (cần để đọc nhiệt độ CPU).
pub fn pawnio_installed() -> bool {
    reg::exists(reg::LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\PawnIO")
}

enum Model {
    Intel,
    /// Zen trở lên; số trừ khỏi cảm biến ở vài dòng CPU báo cao hơn thật.
    Zen(f64),
}

/// Cảm biến trong CPU qua driver PawnIO. Mở được khi có quyền admin và đã cài driver.
pub struct CpuSensor {
    device: Handle,
    model: Model,
}

unsafe impl Send for CpuSensor {}

const LOAD: u32 = 2_712_805_508;
const EXECUTE: u32 = 2_712_805_636;

fn cpu_model() -> Option<(Model, &'static [u8])> {
    let id = __cpuid(0);
    let vendor = [id.ebx, id.edx, id.ecx].map(u32::to_le_bytes).concat();
    let sig = __cpuid(1).eax;
    let family = ((sig >> 8) & 15) + ((sig >> 20) & 255);
    match vendor.as_slice() {
        b"GenuineIntel" => Some((Model::Intel, include_bytes!("../pawnio/IntelMSR.bin"))),
        b"AuthenticAMD" if family >= 0x17 => {
            let name: Vec<u8> = (0x8000_0002u32..=0x8000_0004).flat_map(|l| { let r = __cpuid(l); [r.eax, r.ebx, r.ecx, r.edx].map(u32::to_le_bytes).concat() }).collect();
            let name = String::from_utf8_lossy(&name).into_owned();
            let has = |list: &[&str]| list.iter().any(|x| name.contains(x));
            let offset = if has(&["1600X", "1700X", "1800X"]) {
                20.0
            } else if has(&["Threadripper 19", "Threadripper 29"]) {
                27.0
            } else if name.contains("2700X") {
                10.0
            } else {
                0.0
            };
            Some((Model::Zen(offset), include_bytes!("../pawnio/AMDFamily17.bin")))
        }
        _ => None,
    }
}

impl CpuSensor {
    pub fn open() -> Option<CpuSensor> {
        let (model, module) = cpu_model()?;
        unsafe {
            let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
            let h = own(CreateFileW(w!(r"\\?\GLOBALROOT\Device\PawnIO"), 3, share, None, OPEN_EXISTING, Default::default(), None).ok()?);
            DeviceIoControl(*h, LOAD, Some(module.as_ptr().cast()), module.len() as u32, None, 0, None, None).ok()?;
            Some(CpuSensor { device: h, model })
        }
    }

    fn call(&self, name: &str, arg: i64) -> Result<u64> {
        let mut input = [0u8; 40];
        input[..name.len()].copy_from_slice(name.as_bytes());
        input[32..].copy_from_slice(&arg.to_le_bytes());
        let (mut out, mut n) = (0u64, 0);
        unsafe { DeviceIoControl(*self.device, EXECUTE, Some(input.as_ptr().cast()), 40, Some((&raw mut out).cast()), 8, Some(&mut n), None)? };
        Ok(out)
    }

    /// (nhiệt độ CPU, nhân nóng nhất).
    pub fn read(&self) -> Option<(f64, Option<f64>)> {
        match self.model {
            Model::Intel => {
                let msr = |i| self.call("ioctl_read_msr", i).ok();
                let tj_max = msr(0x1A2).map(|v| ((v >> 16) & 255) as f64).filter(|t| *t > 0.0).unwrap_or(100.0);
                let temp = |v: u64| (v & 0x8000_0000 != 0).then_some(tj_max - ((v >> 16) & 0x7f) as f64).filter(|c| plausible(*c));
                let hottest = on_each_cpu(|| msr(0x19C).and_then(temp)).into_iter().flatten().reduce(f64::max);
                let package = msr(0x1B1).and_then(temp).or(hottest)?;
                Some((package, hottest))
            }
            Model::Zen(offset) => {
                // Các công cụ đo phần cứng cùng dùng khoá này khi đọc thanh ghi PCI.
                let v = instance::with_mutex(w!(r"Global\Access_PCI"), 100, || self.call("ioctl_read_smn", 0x59800).ok())??;
                let raw = ((v as u32) >> 21) as f64 * 0.125 - if v & 0x80000 != 0 { 49.0 } else { 0.0 } - offset;
                plausible(raw).then_some((round1(raw), None))
            }
        }
    }
}

/// Chạy `f` lần lượt trên từng nhân logic của nhóm 0 (thanh ghi nhiệt là của riêng từng nhân).
fn on_each_cpu<T>(f: impl Fn() -> T) -> Vec<T> {
    let mut out = vec![];
    unsafe {
        let t = GetCurrentThread();
        let mut old = GROUP_AFFINITY::default();
        for i in 0..GetActiveProcessorCount(0).min(64) {
            let one = GROUP_AFFINITY { Mask: 1 << i, ..Default::default() };
            if SetThreadGroupAffinity(t, &one, (i == 0).then_some(&raw mut old)).as_bool() {
                out.push(f());
            }
        }
        if old.Mask != 0 {
            let _ = SetThreadGroupAffinity(t, &old, None);
        }
    }
    out
}

/// Vùng nhiệt ACPI (không cần admin). Trên laptop thường gần với nhiệt CPU, trên máy bàn có khi là số cố định vô nghĩa.
pub fn acpi_cpu() -> Option<f64> {
    wmi::query(r"root\cimv2", &["HighPrecisionTemperature", "Temperature"], "Win32_PerfFormattedData_Counters_ThermalZoneInformation")
        .iter()
        .filter_map(|r| {
            // HighPrecisionTemperature: phần mười độ Kelvin; Temperature: độ Kelvin.
            let hp = r.int("HighPrecisionTemperature").filter(|v| *v > 0).map(|v| v as f64 / 10.0);
            Some(hp.or(r.int("Temperature").filter(|v| *v > 0).map(|v| v as f64))? - 273.15)
        })
        // 27,85 °C (301 K) là giá trị mặc định của nhiều BIOS khi không có cảm biến thật.
        .filter(|c| *c > 15.0 && *c < 120.0 && (c - 27.85).abs() > 0.2)
        .reduce(f64::max)
}
