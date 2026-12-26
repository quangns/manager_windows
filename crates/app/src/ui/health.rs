//! Sức khỏe máy: điểm và nhận xét, nhiệt độ, app làm nóng máy, cấu hình, pin, ổ cứng, độ ổn định, đo tốc độ ổ.
use super::*;
use crate::bridge::{Thermal, service};
use crate::texts::number;
use mw_core::health::*;
use mw_core::i18n::{age, duration, fs};
use mw_core::ipc::{DriveLetter, cmd as ipc_cmd};
use mw_core::thermal::{self, HeatSource, ThermalSnapshot};
use mw_core::util::*;
use mw_win::{disk_speed, files, hardware, meters, process, sys};
use std::collections::BTreeMap;
use std::sync::Mutex;

const TAB: usize = 1;

/// Bộ đo dùng ở luồng nền, giữ mốc giữa các lần đo.
#[derive(Default)]
struct Meters {
    cpu: meters::CpuMeter,
    gpu: Option<meters::GpuMeter>,
    processes: process::Sampler,
}

struct Checked {
    config: hardware::MachineConfig,
    battery: BatteryReport,
    disks: Vec<DiskReport>,
    smart: bool,
    events: SystemEvents,
    perf: Performance,
    result: HealthResult,
    drives: Vec<String>,
}

pub struct HealthTab {
    ctx: Rc<Ctx>,
    meters: Arc<Mutex<Meters>>,
    sampling: StdCell<bool>,
    last: RefCell<Option<Checked>>,
    speed: RefCell<Option<Cancel>>,
    /// Độ phân mảnh đã đo từ lúc mở cửa sổ, theo chữ cái ổ.
    fragmentation: RefCell<BTreeMap<char, Fragmentation>>,
}

fn tone_of(l: Lv) -> i32 {
    match l {
        Lv::Critical => tone::CRITICAL,
        Lv::Warn => tone::WARN,
        Lv::Info => tone::NORMAL,
        Lv::Ok => tone::GOOD,
    }
}

fn check(meters: &Mutex<Meters>) -> Checked {
    meters.lock().unwrap().cpu.sample();
    let start = std::time::Instant::now();
    let (config, battery, mut disks, events) = (hardware::config(), hardware::battery(), hardware::disks(true), hardware::events(30));
    // Chỉ số SMART cần quyền admin: app thường không đọc được thì nhờ dịch vụ nền (chạy quyền SYSTEM).
    let has = |d: &[DiskReport]| d.iter().any(|d| d.reliability.is_some());
    if !has(&disks) && !disks.is_empty() {
        let map: Vec<DiskReliability> = service(ipc_cmd::GET_DISK_RELIABILITY, ()).unwrap_or_default();
        disks.iter_mut().for_each(|d| d.reliability = map.iter().find(|r| r.device_id == d.device_id).cloned());
    }
    std::thread::sleep(Duration::from_millis(500).saturating_sub(start.elapsed())); // đủ khoảng để đo CPU
    let perf = hardware::performance(meters.lock().unwrap().cpu.sample());
    let thermal: Option<Thermal> = bridge::ask(cmd::THERMAL, ()).ok();
    let input = HealthInput { battery: battery.clone(), disks: disks.clone(), events: events.clone(), performance: perf.clone(), thermal: thermal.map(|t| t.snapshot) };
    let drives = files::all_drives().iter().map(|d| dashboard::drive_name(d).to_string()).collect();
    Checked { smart: has(&disks), result: evaluate(&input), config, battery, disks, events, perf, drives }
}

fn row(key: &str, value: impl Into<SharedString>) -> Info {
    Info { label: t(key).into(), value: value.into() }
}

fn some(key: &str, value: Option<String>) -> Option<Info> {
    value.map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).map(|v| row(key, v))
}

fn config_rows(c: &hardware::MachineConfig) -> Vec<Info> {
    let text = |s: &Option<String>| s.clone().unwrap_or_default();
    let serial = c.serial.clone().filter(|s| !s.to_uppercase().contains("O.E.M") && s != "Default string");
    let cpu = c.cpu.as_ref().map(|n| {
        let ghz = trim_num(c.max_mhz as f64 / 1000.0, 2);
        format!("{n}\n{}", f("Health_C_CpuDetail", &[("cores", &c.cores), ("threads", &c.threads), ("ghz", &ghz)]))
    });
    let ram = (c.ram_bytes > 0).then(|| {
        let slots = (c.ram_slots_total > 0).then(|| f("Health_C_Slots", &[("used", &c.ram_slots_used), ("total", &c.ram_slots_total)]));
        [Some(format_bytes(c.ram_bytes)), c.ram_detail.clone(), slots].into_iter().flatten().collect::<Vec<_>>().join("\n")
    });
    let os = c.os.as_ref().map(|o| [Some(o.clone()), c.os_version.clone()].into_iter().flatten().collect::<Vec<_>>().join("\n"));
    [
        some("Health_C_Device", Some(format!("{} {}", text(&c.manufacturer), text(&c.model)))),
        some("Health_C_Serial", serial),
        some("Health_C_Cpu", cpu),
        some("Health_C_Ram", ram),
        some("Health_C_Gpu", Some(c.gpus.join("\n"))),
        some("Health_C_Display", Some(c.displays.join("\n"))),
        some("Health_C_Board", c.motherboard.clone()),
        some("Health_C_Bios", c.bios.clone()),
        some("Health_C_Os", os),
        some("Health_C_Installed", c.installed.map(|d| d.format("%d/%m/%Y").to_string())),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn battery_rows(b: &BatteryReport) -> Vec<Info> {
    let state = match (b.charging, b.on_ac) {
        (Some(true), _) => Some("Health_B_Charging"),
        (_, Some(true)) => Some("Health_B_Plugged"),
        (_, Some(false)) => Some("Health_B_OnBattery"),
        _ => None,
    };
    let mwh = |v: Option<i64>| v.map(|v| format!("{} mWh", number(v)));
    [
        some("Health_B_Charge", b.charge_percent.map(|c| format!("{c}%"))),
        some("Health_B_State", state.map(t)),
        some("Health_B_Remaining", b.estimated_minutes.filter(|m| *m > 0).map(|m| duration(m as f64 * 60.0))),
        some("Health_B_Design", mwh(b.design_mwh)),
        some("Health_B_Full", mwh(b.full_mwh)),
        some("Health_B_Cycles", b.cycles.map(|c| number(c as i64))),
        some("Health_B_Chemistry", b.chemistry.clone()),
        some("Health_B_Model", b.name.clone()),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn disk_view(d: &DiskReport, measured: &BTreeMap<char, Fragmentation>) -> Disk {
    let kind = if d.media == "Unknown" { d.bus.clone() } else { format!("{} {}", d.bus, d.media).trim().to_string() };
    let size = if d.size > 0 { format_bytes(d.size) } else { String::new() };
    let subtitle = [kind, size, d.volumes.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
    let mut level = match d.health.as_str() {
        "Healthy" => tone::GOOD,
        "Warning" => tone::WARN,
        "Unhealthy" => tone::CRITICAL,
        _ => tone::NORMAL,
    };
    let mut details = vec![];
    if let Some(r) = &d.reliability {
        if let Some(c) = r.temperature_c {
            details.push(f("Health_D_Temp", &[("temp", &c)]));
        }
        if let Some(w) = r.wear_percent {
            details.push(f("Health_D_Wear", &[("pct", &w)]));
            if w >= 90 {
                level = tone::CRITICAL;
            } else if w >= 70 && level == tone::GOOD {
                level = tone::WARN;
            }
        }
        if let Some(h) = r.power_on_hours {
            details.push(f("Health_D_Hours", &[("hours", &number(h))]));
        }
        let errors = r.read_errors_uncorrected.unwrap_or(0) + r.write_errors_uncorrected.unwrap_or(0);
        details.push(if errors > 0 { f("Health_D_Errors", &[("count", &errors)]) } else { t("Health_D_NoErrors") });
    }
    let volumes = d.volumes.split_whitespace().filter_map(|v| Some((v, measured.get(&v.chars().next()?)?)));
    details.extend(volumes.map(|(drive, m)| f("Health_D_Frag", &[("drive", &drive), ("pct", &m.percent)])));
    Disk { name: d.name.clone().into(), subtitle: subtitle.into(), health: t(&format!("Health_D_{}", d.health)).into(), tone: level, details: details.join(" · ").into() }
}

fn temps(s: &ThermalSnapshot) -> Vec<Temp> {
    let exact = s.cpu_source.as_deref() == Some("sensor");
    let cpu = match s.cpu_c {
        Some(c) => {
            let core = s.cpu_max_core_c.filter(|m| *m > c + 1.0).map(|m| f("Health_T_HottestCore", &[("temp", &format!("{m:.0}"))])).unwrap_or_default();
            Temp {
                text: format!("{c:.0} °C").into(),
                tone: if exact { heat_tone(thermal::cpu_level(c)) } else { tone::NORMAL },
                detail: if exact { core } else { t("Health_T_Acpi") }.into(),
                ..Default::default()
            }
        }
        None => Temp { text: "–".into(), detail: t("Health_T_NoCpu").into(), ..Default::default() },
    };
    let gpu = s.gpus.iter().map(|g| {
        let main = g.main_c();
        let hot = g.hot_spot_c.filter(|_| g.core_c.is_some()).map(|c| f("Health_T_HotSpot", &[("temp", &format!("{c:.0}"))]));
        let mem = g.memory_c.map(|c| f("Health_T_Memory", &[("temp", &format!("{c:.0}"))]));
        Temp {
            label: "GPU".into(),
            name: g.name.clone().into(),
            text: main.map_or("–".into(), |c| format!("{c:.0} °C")).into(),
            tone: main.map_or(tone::NORMAL, |c| heat_tone(thermal::gpu_level(c))),
            detail: hot.into_iter().chain(mem).collect::<Vec<_>>().join(" · ").into(),
        }
    });
    std::iter::once(Temp { label: "CPU".into(), ..cpu }).chain(gpu).collect()
}

/// Nhiệt độ bình thường thì chữ màu thường, không tô xanh.
fn heat_tone(l: Lv) -> i32 {
    if matches!(l, Lv::Ok | Lv::Info) { tone::NORMAL } else { tone_of(l) }
}

impl HealthTab {
    pub fn new(ctx: Rc<Ctx>) -> Rc<Self> {
        let me = Rc::new(HealthTab { ctx, meters: Default::default(), sampling: Default::default(), last: Default::default(), speed: Default::default(), fragmentation: Default::default() });
        let win = me.ctx.win();
        let g = win.global::<Health>();
        let a = me.clone();
        g.on_refresh(move || a.refresh());
        let a = me.clone();
        g.on_copy(move || a.copy());
        g.on_get_pawnio(|| _ = files::open("https://github.com/namazso/PawnIO.Setup/releases/latest"));
        let a = me.clone();
        g.on_speed_test(move || a.speed_test());
        let a = me.clone();
        g.on_analyze(move || a.analyze());
        g.on_open_optimizer(|| _ = files::launch("dfrgui.exe", ""));
        me
    }

    fn refresh(self: &Rc<Self>) {
        let (m, me) = (self.meters.clone(), self.clone());
        self.ctx.run(TAB, move |_| check(&m), move |c| {
            *me.last.borrow_mut() = Some(c);
            me.fill();
            me.tick();
            f("Health_CheckedAt", &[("time", &chrono::Local::now().format("%H:%M"))])
        });
        self.ctx.status(TAB, t("Health_Checking"));
    }

    fn fill(&self) {
        let last = self.last.borrow();
        let Some(c) = &*last else { return };
        let win = self.ctx.win();
        let g = win.global::<Health>();
        let r = &c.result;
        g.set_ready(true);
        g.set_score(r.score);
        g.set_grade(t(&format!("Health_Grade_{}", r.grade)).into());
        g.set_grade_tone(match r.grade {
            "fair" => tone::WARN,
            "poor" => tone::CRITICAL,
            _ => tone::GOOD,
        });
        let problems = r.findings.iter().filter(|f| matches!(f.level, Lv::Critical | Lv::Warn)).count();
        g.set_summary(if problems == 0 { t("Health_NoProblems") } else { f("Health_Problems", &[("count", &problems)]) }.into());
        let mut notes: Vec<Note> = r
            .findings
            .iter()
            .map(|x| Note {
                icon: match x.category {
                    "battery" => icons::BATTERY_5,
                    "disk" => icons::HARD_DRIVE,
                    "stability" => icons::WARNING,
                    "temperature" => icons::TEMPERATURE,
                    _ => icons::GAUGE,
                }
                .into(),
                tone: tone_of(x.level),
                text: fs(x.key, &x.args).into(),
                action: x.tab.map(|_| t("Act_View")).unwrap_or_default().into(),
                tab: x.tab.unwrap_or_default().into(),
            })
            .collect();
        if notes.is_empty() {
            notes.push(Note { icon: icons::CHECKMARK_CIRCLE.into(), tone: tone::GOOD, text: t("Health_AllGood").into(), ..Default::default() });
        }
        g.set_notes(list(notes));
        g.set_config(list(config_rows(&c.config)));

        let b = &c.battery;
        g.set_has_battery(b.present);
        let health = b.health_percent();
        g.set_battery(health.map_or("–".into(), |h| format!("{h:.0}%")).into());
        g.set_battery_ratio(health.unwrap_or(0.0) as f32 / 100.0);
        g.set_battery_tone(match health {
            Some(h) if h < 50.0 => tone::CRITICAL,
            Some(h) if h < 70.0 => tone::WARN,
            _ => tone::GOOD,
        });
        let note = match (b.present, health) {
            (false, _) => t("Health_B_None"),
            (_, Some(h)) => f("Health_B_Wear", &[("pct", &format!("{:.0}", 100.0 - h))]),
            _ => t("Health_B_NoCapacity"),
        };
        g.set_battery_note(note.into());
        g.set_battery_rows(list(if b.present { battery_rows(b) } else { vec![] }));

        g.set_disks(list(c.disks.iter().map(|d| disk_view(d, &self.fragmentation.borrow())).collect()));
        let no_smart = if self.ctx.host.portable { "Health_D_NoSmartPortable" } else { "Health_D_NoSmart" };
        g.set_disk_note(if c.smart || c.disks.is_empty() { String::new() } else { t(no_smart) }.into());

        let e = &c.events;
        g.set_stability(list(if e.readable {
            vec![
                row("Health_S_Bsod", number(e.blue_screens as i64)),
                row("Health_S_Shutdown", number(e.unexpected_shutdowns as i64)),
                row("Health_S_Whea", number(e.hardware_errors as i64)),
                row("Health_S_Disk", number(e.disk_errors as i64)),
            ]
        } else {
            vec![row("Health_S_Log", t("Health_S_Unreadable"))]
        }));
        let p = &c.perf;
        g.set_perf(list(vec![
            row("Health_P_Uptime", age(p.uptime_seconds as f64)),
            row("Health_P_Processes", number(p.processes as i64)),
            row("Health_P_Startup", number(p.startup_apps as i64)),
            row("Health_P_CFree", format!("{} ({:.0}%)", format_bytes(p.system_free), p.system_free_percent)),
        ]));
        let old = g.get_drives().row_data(g.get_drive().max(0) as usize);
        g.set_drives(strings(c.drives.iter().map(|d| d.as_str())));
        g.set_drive(c.drives.iter().position(|d| old.as_ref().is_some_and(|o| o == d)).unwrap_or(0) as i32);
    }

    fn show_live(&self, thermal: Option<Thermal>, heat: Vec<HeatSource>, cpu: f64) {
        let win = self.ctx.win();
        let g = win.global::<Health>();
        let mem = sys::memory();
        g.set_cpu(cpu as f32 / 100.0);
        g.set_ram(mem.used_percent() as f32 / 100.0);
        g.set_ram_text(f("Health_RamUse", &[("used", &format_bytes(mem.total - mem.free)), ("total", &format_bytes(mem.total))]).into());

        let s = thermal.clone().unwrap_or_default().snapshot;
        let exact = s.cpu_source.as_deref() == Some("sensor");
        let needs_driver = !exact && thermal.as_ref().is_some_and(|t| t.needs_pawnio);
        g.set_temps(list(if thermal.is_some() { temps(&s) } else { vec![] }));
        g.set_pawnio(needs_driver);
        let hint = match () {
            _ if thermal.is_none() => t("Health_T_Reading"),
            _ if exact => String::new(),
            _ if needs_driver => t("Health_T_NeedPawnIo"),
            _ if self.ctx.host.portable => t("Health_T_NeedAdminPortable"),
            _ => t("Health_T_NeedService"),
        };
        g.set_temp_hint(hint.into());

        let hot = (exact && s.cpu_c.is_some_and(|c| thermal::cpu_level(c) != Lv::Ok)) || s.gpus.iter().filter_map(|g| g.main_c()).any(|c| thermal::gpu_level(c) != Lv::Ok);
        g.set_hot(hot);
        let summary = match heat.first().filter(|h| h.cpu + h.gpu >= 15.0) {
            Some(h) => f(if hot { "Health_Heat_HotCause" } else { "Health_Heat_Top" }, &[("app", &h.name), ("cpu", &format!("{:.0}", h.cpu)), ("gpu", &format!("{:.0}", h.gpu))]),
            None => t(if hot { "Health_Heat_HotNoCause" } else { "Health_Heat_Idle" }),
        };
        g.set_heat_summary(summary.into());
        let view = heat.iter().map(|h| Heat {
            name: if h.processes > 1 { format!("{} ×{}", h.name, h.processes) } else { h.name.clone() }.into(),
            cpu: format!("{:.0}%", h.cpu).into(),
            cpu_ratio: h.cpu as f32 / 100.0,
            gpu: format!("{:.0}%", h.gpu).into(),
            gpu_ratio: h.gpu as f32 / 100.0,
            tone: if h.cpu >= 50.0 || h.gpu >= 70.0 { tone::CRITICAL } else if h.cpu >= 20.0 || h.gpu >= 40.0 { tone::WARN } else { tone::NORMAL },
        });
        g.set_heat(list(view.collect()));
    }

    fn speed_test(self: &Rc<Self>) {
        if let Some(ct) = &*self.speed.borrow() {
            return ct.cancel();
        }
        const SIZE_MB: usize = 512;
        let win = self.ctx.win();
        let g = win.global::<Health>();
        let Some(drive) = g.get_drives().row_data(g.get_drive().max(0) as usize).map(|d| d.to_string()) else { return };
        if files::drive(&drive).is_some_and(|d| d.free < (SIZE_MB as i64 + 1024) << 20) {
            return self.ctx.status(TAB, f("Health_Speed_NoSpace", &[("drive", &drive)]));
        }
        let ct = Cancel::default();
        *self.speed.borrow_mut() = Some(ct.clone());
        g.set_testing(true);
        g.set_progress(0.0);
        g.set_read("…".into());
        g.set_write("…".into());
        g.set_rating("".into());
        let (me, root, cancel) = (self.clone(), format!("{drive}\\"), ct.clone());
        let progress = |v: f32| on_ui(move || with_ui(|u| u.ctx.win().global::<Health>().set_progress(v)));
        self.ctx.run(TAB, move |_| disk_speed::run(&root, SIZE_MB, progress, &ct).map_err(|e| e.message()), move |r| {
            *me.speed.borrow_mut() = None;
            let win = me.ctx.win();
            let g = win.global::<Health>();
            g.set_testing(false);
            let speed = |v: f64| SharedString::from(format!("{} MB/s", number(v.round() as i64)));
            let (write, read, status) = match r {
                Ok((w, r)) => {
                    g.set_rating(t(&format!("Health_Speed_{}", rate_disk_speed(r))).into());
                    (speed(w), speed(r), f("Health_Speed_Done", &[("drive", &drive)]))
                }
                Err(_) if cancel.is_set() => ("–".into(), "–".into(), t("Health_Speed_Cancelled")),
                Err(e) => ("–".into(), "–".into(), error_text(e)),
            };
            g.set_write(write);
            g.set_read(read);
            status
        });
        let running = g.get_drives().row_data(g.get_drive().max(0) as usize).unwrap_or_default();
        self.ctx.status(TAB, f("Health_Speed_Running", &[("drive", &running)]));
    }

    /// Đo độ phân mảnh của ổ đang chọn. App thường không đủ quyền thì nhờ dịch vụ nền.
    fn analyze(self: &Rc<Self>) {
        let win = self.ctx.win();
        let g = win.global::<Health>();
        let Some(drive) = g.get_drives().row_data(g.get_drive().max(0) as usize) else { return };
        let Some(letter) = drive.chars().next() else { return };
        g.set_analyzing(true);
        g.set_fragmentation("".into());
        let job = move |_: &Host| {
            let own = hardware::fragmentation(letter);
            if own.code != Fragmentation::ACCESS_DENIED { own } else { service(ipc_cmd::ANALYZE_FRAGMENTATION, DriveLetter { drive: letter }).unwrap_or(own) }
        };
        let (me, name) = (self.clone(), drive.clone());
        self.ctx.run(TAB, job, move |r| {
            let win = me.ctx.win();
            let g = win.global::<Health>();
            g.set_analyzing(false);
            let media = me.last.borrow().as_ref().and_then(|c| c.disks.iter().find(|d| d.volumes.contains(letter)).map(|d| d.media.clone())).unwrap_or_default();
            let (text, level) = if r.code == Fragmentation::OK {
                let advice = r.advice(&media);
                let args: [(&str, &dyn std::fmt::Display); 4] = [("drive", &name), ("pct", &r.percent), ("count", &number(r.fragmented_files)), ("total", &number(r.files))];
                (format!("{} {}", f("Health_Frag_Result", &args), t(&format!("Health_Frag_{advice}"))), if matches!(advice, "high" | "maybe") { tone::WARN } else { tone::NORMAL })
            } else {
                let key = match r.code {
                    Fragmentation::ACCESS_DENIED if me.ctx.host.portable => "Health_Frag_E_AdminPortable",
                    Fragmentation::ACCESS_DENIED => "Health_Frag_E_Admin",
                    Fragmentation::NOT_SUPPORTED => "Health_Frag_E_Unsupported",
                    Fragmentation::DIRTY => "Health_Frag_E_Dirty",
                    Fragmentation::BUSY => "Health_Frag_E_Busy",
                    _ => "Health_Frag_E_Other",
                };
                (f(key, &[("drive", &name), ("code", &r.code)]), tone::WARN)
            };
            g.set_fragmentation(text.into());
            g.set_fragmentation_tone(level);
            let done = r.code == Fragmentation::OK;
            if done {
                me.fragmentation.borrow_mut().insert(letter, r);
                me.fill();
            }
            f(if done { "Health_Frag_Done" } else { "Health_Frag_Failed" }, &[("drive", &name)])
        });
        self.ctx.status(TAB, f("Health_Frag_Running", &[("drive", &drive)]));
    }

    /// Báo cáo dạng chữ để gửi thợ / bộ phận IT.
    fn copy(&self) {
        let win = self.ctx.win();
        let g = win.global::<Health>();
        let mut s = format!("Manager Windows — {} — {}\r\n", t("Tab_Health"), chrono::Local::now().format("%d/%m/%Y %H:%M"));
        s += &format!("{}: {}/100 ({})\r\n", t("Health_Score"), g.get_score(), g.get_grade());
        g.get_notes().iter().for_each(|n| s += &format!("  • {}\r\n", n.text));
        let mut section = |title: &str, rows: Vec<(String, String)>| {
            s += &format!("\r\n{}\r\n", t(title).to_uppercase());
            rows.iter().for_each(|(l, v)| s += &format!("  {l}: {}\r\n", v.replace('\n', "; ")));
        };
        let info = |m: slint::ModelRc<Info>| m.iter().map(|i| (i.label.to_string(), i.value.to_string())).collect::<Vec<_>>();
        let extra = |text: &str, more: &str| if more.is_empty() { text.to_string() } else { format!("{text} ({more})") };
        section("Health_Config", info(g.get_config()));
        if g.get_has_battery() {
            section("Health_Battery", std::iter::once((t("Health_B_Health"), g.get_battery().to_string())).chain(info(g.get_battery_rows())).collect());
        }
        section("Health_Disks", g.get_disks().iter().map(|d| (format!("{} ({})", d.name, d.subtitle), extra(&d.health, &d.details))).collect());
        section("Health_Temps", g.get_temps().iter().map(|t| (format!("{} {}", t.label, t.name).trim().to_string(), extra(&t.text, &t.detail))).collect());
        section("Health_Heat", g.get_heat().iter().map(|h| (h.name.to_string(), format!("CPU {}, GPU {}", h.cpu, h.gpu))).collect());
        section("Health_Stability", info(g.get_stability()));
        section("Health_Perf", info(g.get_perf()));
        if g.get_read().contains("MB/s") {
            let drive = g.get_drives().row_data(g.get_drive().max(0) as usize).unwrap_or_default();
            s += &format!("  {} {drive}: {} {}, {} {}\r\n", t("Health_Speed"), t("Health_Speed_Write"), g.get_write(), t("Health_Speed_Read"), g.get_read());
        }
        let r = desktop::copy_text(self.ctx.hwnd(), &s);
        self.ctx.status(TAB, r.map_or_else(|e| error_text(e.message()), |()| t("Health_Copied")));
    }
}

impl Page for Rc<HealthTab> {
    fn show(&self) {
        if self.last.borrow().is_none() { self.refresh() } else { self.tick() }
    }

    fn tick(&self) {
        if self.sampling.replace(true) {
            return;
        }
        let (m, me) = (self.meters.clone(), self.clone());
        let job = move || {
            let mut m = m.lock().unwrap();
            let gpu = m.gpu.get_or_insert_default().sample().1;
            let heat = thermal::top_heat_sources(&m.processes.sample(), &gpu, 6);
            (bridge::ask::<Thermal>(cmd::THERMAL, ()).ok(), heat, m.cpu.sample())
        };
        work(job, move |(thermal, heat, cpu)| {
            me.sampling.set(false);
            me.show_live(thermal, heat, cpu);
        });
    }

    fn relabel(&self) {
        self.fill();
        self.tick();
    }
}
