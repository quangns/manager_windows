//! Cấu hình máy, pin, ổ cứng, nhật ký lỗi của Windows. Mỗi phần đọc riêng, lỗi phần nào trả rỗng phần đó. Chỉ đọc.
use crate::reg::{self, LOCAL_MACHINE};
use crate::wmi::{self, Row, query};
use crate::{Wide, sys};
use chrono::NaiveDateTime;
use mw_core::health::*;
use mw_core::util::*;
use std::collections::{BTreeMap, HashMap};
use windows::Win32::System::EventLog::*;

const CIM: &str = r"root\cimv2";
const WMI: &str = r"root\WMI";
const STORAGE: &str = r"root\Microsoft\Windows\Storage";

#[derive(Clone, Debug, Default)]
pub struct MachineConfig {
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub cpu: Option<String>,
    pub cores: i64,
    pub threads: i64,
    pub max_mhz: i64,
    pub ram_bytes: i64,
    pub ram_detail: Option<String>,
    pub ram_slots_used: i64,
    pub ram_slots_total: i64,
    pub gpus: Vec<String>,
    pub displays: Vec<String>,
    pub motherboard: Option<String>,
    pub bios: Option<String>,
    pub os: Option<String>,
    pub os_version: Option<String>,
    pub installed: Option<NaiveDateTime>,
    pub booted: Option<NaiveDateTime>,
}

fn both(r: &Row, a: &str, b: &str) -> Option<String> {
    let s = [r.str(a), r.str(b)].into_iter().flatten().collect::<Vec<_>>().join(" ");
    (!s.is_empty()).then_some(s)
}

pub fn config() -> MachineConfig {
    let first = |cols: &[&'static str], class: &str| query(CIM, cols, class).into_iter().next();
    let mut m = MachineConfig::default();
    if let Some(r) = first(&["Manufacturer", "Model", "TotalPhysicalMemory"], "Win32_ComputerSystem") {
        (m.manufacturer, m.model) = (r.str("Manufacturer"), r.str("Model"));
        m.ram_bytes = r.int("TotalPhysicalMemory").unwrap_or(0);
    }
    if let Some(r) = first(&["Manufacturer", "SMBIOSBIOSVersion", "ReleaseDate", "SerialNumber"], "Win32_BIOS") {
        m.serial = r.str("SerialNumber");
        let date = r.date("ReleaseDate").map(|d| d.format(" (%d/%m/%Y)").to_string()).unwrap_or_default();
        m.bios = both(&r, "Manufacturer", "SMBIOSBIOSVersion").map(|b| b + &date);
    }
    m.motherboard = first(&["Manufacturer", "Product"], "Win32_BaseBoard").and_then(|r| both(&r, "Manufacturer", "Product"));
    if let Some(r) = first(&["Caption", "Version", "BuildNumber", "OSArchitecture", "InstallDate", "LastBootUpTime"], "Win32_OperatingSystem") {
        m.os = both(&r, "Caption", "OSArchitecture");
        let key = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
        let display = reg::string(LOCAL_MACHINE, key, "DisplayVersion").or_else(|| reg::string(LOCAL_MACHINE, key, "ReleaseId"));
        m.os_version = match display {
            Some(d) => {
                let ubr = reg::dword(LOCAL_MACHINE, key, "UBR").unwrap_or(0);
                Some(format!("{d} (build {}.{ubr})", r.str("BuildNumber").unwrap_or_default()))
            }
            None => r.str("Version"),
        };
        (m.installed, m.booted) = (r.date("InstallDate"), r.date("LastBootUpTime"));
    }
    let cpus = query(CIM, &["Name", "NumberOfCores", "NumberOfLogicalProcessors", "MaxClockSpeed"], "Win32_Processor");
    if let Some(c) = cpus.first() {
        (m.cpu, m.max_mhz) = (c.str("Name"), c.int("MaxClockSpeed").unwrap_or(0));
    }
    let sum = |rows: &[Row], col: &str| rows.iter().filter_map(|r| r.int(col)).sum::<i64>();
    (m.cores, m.threads) = (sum(&cpus, "NumberOfCores"), sum(&cpus, "NumberOfLogicalProcessors"));
    let mem = query(CIM, &["Capacity", "Speed", "ConfiguredClockSpeed", "SMBIOSMemoryType"], "Win32_PhysicalMemory");
    let capacity = sum(&mem, "Capacity");
    if capacity > 0 {
        m.ram_bytes = capacity;
    }
    m.ram_detail = ram_detail(&mem);
    m.ram_slots_used = mem.len() as i64;
    m.ram_slots_total = sum(&query(CIM, &["MemoryDevices"], "Win32_PhysicalMemoryArray"), "MemoryDevices").max(m.ram_slots_used);
    let vram = gpu_memory();
    let cols = ["Name", "AdapterRAM", "CurrentHorizontalResolution", "CurrentVerticalResolution", "CurrentRefreshRate"];
    for g in query(CIM, &cols, "Win32_VideoController") {
        let Some(name) = g.str("Name") else { continue };
        let bytes = vram.get(&name.to_lowercase()).copied().or(g.int("AdapterRAM")).unwrap_or(0);
        // Card onboard dùng chung RAM: số này nhỏ, không có ý nghĩa thì không ghi.
        m.gpus.push(if bytes >= 256 << 20 { format!("{name} ({})", gb(bytes)) } else { name });
        if let (Some(w), Some(h)) = (g.int("CurrentHorizontalResolution").filter(|x| *x > 0), g.int("CurrentVerticalResolution").filter(|x| *x > 0)) {
            let hz = g.int("CurrentRefreshRate").filter(|x| *x > 1).map(|x| format!(" @ {x} Hz")).unwrap_or_default();
            m.displays.push(format!("{w} × {h}{hz}"));
        }
    }
    m
}

fn gb(bytes: i64) -> String {
    format!("{} GB", trim_num(bytes as f64 / (1u64 << 30) as f64, 1))
}

/// "2 × 8 GB DDR4 3200 MHz".
fn ram_detail(mem: &[Row]) -> Option<String> {
    let first = mem.first()?;
    let mut groups: BTreeMap<i64, i32> = BTreeMap::new();
    for r in mem {
        *groups.entry(r.int("Capacity").unwrap_or(0)).or_default() += 1;
    }
    let mut s = groups.iter().rev().map(|(size, n)| format!("{n} × {}", gb(*size))).collect::<Vec<_>>().join(" + ");
    let kind = match first.int("SMBIOSMemoryType").unwrap_or(0) {
        20 => " DDR",
        21 => " DDR2",
        24 => " DDR3",
        26 => " DDR4",
        27 => " LPDDR",
        28 => " LPDDR2",
        29 => " LPDDR3",
        30 => " LPDDR4",
        34 => " DDR5",
        35 => " LPDDR5",
        _ => "",
    };
    s.push_str(kind);
    if let Some(speed) = first.int("ConfiguredClockSpeed").filter(|x| *x > 0).or(first.int("Speed")).filter(|x| *x > 0) {
        s.push_str(&format!(" {speed} MHz"));
    }
    Some(s)
}

/// Bộ nhớ card thật (AdapterRAM của WMI là số 32 bit nên tối đa 4 GB), theo tên card chữ thường.
fn gpu_memory() -> HashMap<String, i64> {
    const CLASS: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    let mut out = HashMap::new();
    let Ok(keys) = LOCAL_MACHINE.open(CLASS).and_then(|k| k.keys().map(|i| i.collect::<Vec<_>>())) else { return out };
    for k in keys.iter().filter_map(|n| LOCAL_MACHINE.open(format!("{CLASS}\\{n}")).ok()) {
        let (Ok(name), Some(b)) = (k.get_string("DriverDesc"), reg::bytes(&k, "HardwareInformation.qwMemorySize")) else { continue };
        let mut n = [0u8; 8];
        let len = b.len().min(8);
        n[..len].copy_from_slice(&b[..len]);
        if i64::from_le_bytes(n) > 0 {
            out.insert(name.to_lowercase(), i64::from_le_bytes(n));
        }
    }
    out
}

pub fn battery() -> BatteryReport {
    let power = sys::power();
    let cols = ["Name", "Chemistry", "EstimatedChargeRemaining"];
    let w32 = query(CIM, &cols, "Win32_Battery").into_iter().next();
    // BatteryFlag 128 = không có pin, 255 = không rõ.
    if w32.is_none() && power.is_none_or(|p| p.BatteryFlag == 128 || p.BatteryFlag == 255) {
        return BatteryReport::default();
    }
    let sum = |class: &str, col: &'static str| {
        let v: i64 = query(WMI, &[col], class).iter().filter_map(|r| r.int(col)).filter(|x| *x > 0).sum();
        (v > 0).then_some(v)
    };
    let on_ac = power.filter(|p| p.ACLineStatus <= 1).map(|p| p.ACLineStatus == 1);
    BatteryReport {
        present: true,
        name: w32.as_ref().and_then(|r| r.str("Name")),
        chemistry: w32.as_ref().and_then(|r| r.int("Chemistry")).and_then(|c| {
            Some(match c {
                3 => "Lead Acid",
                4 => "NiCd",
                5 => "NiMH",
                6 => "Li-ion",
                7 => "Zinc air",
                8 => "Li-polymer",
                _ => return None,
            })
        }).map(String::from),
        charge_percent: power
            .filter(|p| p.BatteryLifePercent <= 100)
            .map(|p| p.BatteryLifePercent as i32)
            .or_else(|| w32.as_ref()?.int("EstimatedChargeRemaining").map(|x| x as i32)),
        on_ac,
        charging: query(WMI, &["Charging"], "BatteryStatus")
            .first()
            .and_then(|r| r.bool("Charging"))
            .or(power.filter(|p| p.BatteryFlag != 255).map(|p| p.BatteryFlag & 8 != 0)),
        design_mwh: sum("BatteryStaticData", "DesignedCapacity"),
        full_mwh: sum("BatteryFullChargedCapacity", "FullChargedCapacity"),
        cycles: query(WMI, &["CycleCount"], "BatteryCycleCount").iter().find_map(|r| r.int("CycleCount").filter(|c| *c > 0)).map(|c| c as i32),
        estimated_minutes: power.filter(|p| p.BatteryLifeTime != u32::MAX && on_ac != Some(true)).map(|p| (p.BatteryLifeTime / 60) as i32),
    }
}

/// Danh sách ổ vật lý (không cần admin). Chỉ số độ bền chỉ có khi `with_reliability` và đủ quyền.
pub fn disks(with_reliability: bool) -> Vec<DiskReport> {
    let system = sys::system_drive().chars().next().unwrap_or('C');
    let mut letters: HashMap<i64, Vec<char>> = HashMap::new();
    for p in query(STORAGE, &["DiskNumber", "DriveLetter"], "MSFT_Partition") {
        // DriveLetter kiểu char16: tuỳ cách đọc ra số hoặc một ký tự.
        let l = p.int("DriveLetter").and_then(|c| char::from_u32(c as u32)).or_else(|| p.str("DriveLetter")?.chars().next());
        if let (Some(l), Some(n)) = (l.filter(char::is_ascii_uppercase), p.int("DiskNumber")) {
            letters.entry(n).or_default().push(l);
        }
    }
    let rel = if with_reliability { reliability() } else { vec![] };
    let cols = ["DeviceId", "FriendlyName", "Model", "MediaType", "BusType", "Size", "HealthStatus", "SpindleSpeed"];
    let mut out: Vec<DiskReport> = query(STORAGE, &cols, "MSFT_PhysicalDisk")
        .iter()
        .map(|d| {
            let id = d.str("DeviceId").unwrap_or_default();
            let mut vols = id.parse().ok().and_then(|n: i64| letters.get(&n).cloned()).unwrap_or_default();
            vols.sort();
            DiskReport {
                name: d.str("FriendlyName").or_else(|| d.str("Model")).unwrap_or_else(|| format!("Disk {id}")),
                media: match d.int("MediaType") {
                    Some(3) => "HDD",
                    Some(4) => "SSD",
                    _ if d.int("SpindleSpeed") == Some(0) => "SSD",
                    _ => "Unknown",
                }.into(),
                bus: match d.int("BusType").unwrap_or(0) {
                    1 => "SCSI",
                    3 => "ATA",
                    6 => "Fibre Channel",
                    7 => "USB",
                    8 => "RAID",
                    10 => "SAS",
                    11 => "SATA",
                    12 => "SD",
                    13 => "MMC",
                    17 => "NVMe",
                    _ => "",
                }.into(),
                size: d.int("Size").unwrap_or(0),
                health: match d.int("HealthStatus") {
                    Some(0) => "Healthy",
                    Some(1) => "Warning",
                    Some(2) => "Unhealthy",
                    _ => "Unknown",
                }.into(),
                system: vols.contains(&system),
                volumes: vols.iter().map(|c| format!("{c}:")).collect::<Vec<_>>().join(" "),
                reliability: rel.iter().find(|r| r.device_id == id).cloned(),
                device_id: id,
            }
        })
        .collect();
    out.sort_by_key(|d| d.device_id.parse().unwrap_or(99));
    out
}

/// Nhiệt độ, độ mòn, số giờ chạy, lỗi đọc/ghi (SMART). Không đủ quyền thì trả rỗng.
pub fn reliability() -> Vec<DiskReliability> {
    let cols = ["DeviceId", "Temperature", "TemperatureMax", "Wear", "PowerOnHours", "ReadErrorsUncorrected", "WriteErrorsUncorrected"];
    query(STORAGE, &cols, "MSFT_StorageReliabilityCounter")
        .iter()
        .filter_map(|r| {
            let within = |c: &str, lo: i64, hi: i64| r.int(c).filter(|v| (lo..=hi).contains(v)).map(|v| v as i32);
            Some(DiskReliability {
                device_id: r.str("DeviceId")?,
                temperature_c: within("Temperature", 1, 149),
                temperature_max_c: within("TemperatureMax", 1, 149),
                wear_percent: within("Wear", 0, 100),
                power_on_hours: r.int("PowerOnHours").filter(|h| *h > 0),
                read_errors_uncorrected: r.int("ReadErrorsUncorrected"),
                write_errors_uncorrected: r.int("WriteErrorsUncorrected"),
            })
        })
        .collect()
}

/// Đo độ phân mảnh của ổ `drive` (chữ cái A–Z). Chỉ phân tích, không sắp xếp lại file. Cần quyền admin.
pub fn fragmentation(drive: char) -> Fragmentation {
    if !drive.is_ascii_alphabetic() {
        return Fragmentation::failed(Fragmentation::NOT_SUPPORTED);
    }
    let wql = format!("SELECT * FROM Win32_Volume WHERE DriveLetter = '{}:'", drive.to_ascii_uppercase());
    let cols = ["FilePercentFragmentation", "TotalFragmentedFiles", "TotalFiles"];
    match wmi::call(CIM, &wql, "DefragAnalysis", "DefragAnalysis", &cols) {
        Ok((Fragmentation::OK, r)) => match r.int(cols[0]) {
            Some(p) => Fragmentation { code: 0, percent: p as i32, fragmented_files: r.int(cols[1]).unwrap_or(0), files: r.int(cols[2]).unwrap_or(0) },
            None => Fragmentation::failed(Fragmentation::UNKNOWN),
        },
        Ok((code, _)) => Fragmentation::failed(code),
        Err(e) => {
            mw_core::log::error("fragmentation", format!("{drive}: {e}"));
            Fragmentation::failed(Fragmentation::UNKNOWN)
        }
    }
}

/// Đếm sự kiện trong nhật ký System khớp điều kiện, tối đa 999. None nếu không đọc được nhật ký.
fn count(condition: &str) -> Option<i32> {
    let xpath = Wide::new(format!("*[System[{condition}]]"));
    unsafe {
        let q = EvtQuery(None, windows::core::w!("System"), xpath.p(), EvtQueryChannelPath.0).ok()?;
        let mut n = 0;
        let mut batch = [0isize; 64];
        while n < 999 {
            let mut got = 0;
            if EvtNext(q, &mut batch, 5000, 0, &mut got).is_err() || got == 0 {
                break;
            }
            n += got as i32;
            for h in &batch[..got as usize] {
                let _ = EvtClose(EVT_HANDLE(*h));
            }
        }
        let _ = EvtClose(q);
        Some(n.min(999))
    }
}

/// Đếm màn hình xanh, tắt máy đột ngột, lỗi phần cứng (WHEA), lỗi ổ đĩa trong `days` ngày.
pub fn events(days: i32) -> SystemEvents {
    let time = format!("TimeCreated[timediff(@SystemTime) <= {}]", days as i64 * 86_400_000);
    let read = || {
        Some(SystemEvents {
            days,
            blue_screens: count(&format!("Provider[@Name='Microsoft-Windows-WER-SystemErrorReporting'] and EventID=1001 and {time}"))?,
            unexpected_shutdowns: count(&format!("Provider[@Name='Microsoft-Windows-Kernel-Power'] and EventID=41 and {time}"))?,
            // Chỉ lỗi (Level 1–2); cảnh báo WHEA đã tự sửa rất hay gặp và vô hại.
            hardware_errors: count(&format!("Provider[@Name='Microsoft-Windows-WHEA-Logger'] and (Level=1 or Level=2) and {time}"))?,
            // disk 7 = bad block, 51 = lỗi khi ghi trang; Ntfs 55 = hỏng cấu trúc hệ thống file.
            disk_errors: count(&format!("Provider[@Name='disk'] and (EventID=7 or EventID=51) and {time}"))?
                + count(&format!("Provider[@Name='Microsoft-Windows-Ntfs' or @Name='Ntfs'] and EventID=55 and {time}"))?,
            readable: true,
        })
    };
    read().unwrap_or(SystemEvents { days, ..Default::default() })
}

/// Từ sau thời điểm này Windows có ghi nhận lần tắt máy không bình thường không (Kernel-Power 41: treo phải tắt nguồn,
/// màn hình xanh, mất điện). Sự kiện được ghi ở lần khởi động kế tiếp.
pub fn unexpected_shutdown_since(utc: mw_core::Utc) -> bool {
    let from = utc.format("%Y-%m-%dT%H:%M:%S%.3fZ");
    count(&format!("Provider[@Name='Microsoft-Windows-Kernel-Power'] and EventID=41 and TimeCreated[@SystemTime>'{from}']")).unwrap_or(0) > 0
}

pub fn performance(cpu: f64) -> Performance {
    let m = sys::memory();
    let c = crate::files::drive(sys::system_drive()).unwrap_or_default();
    Performance {
        cpu,
        ram_total: m.total,
        ram_free: m.free,
        uptime_seconds: sys::uptime_seconds(),
        processes: crate::process::snapshot().len() as i32,
        startup_apps: reg::startup_apps() as i32,
        system_free_percent: if c.total > 0 { 100.0 * c.free as f64 / c.total as f64 } else { 0.0 },
        system_free: c.free,
    }
}
