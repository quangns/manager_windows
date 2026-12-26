use mw_core::health::*;
use mw_core::processes::ProcessSample;
use mw_core::thermal::*;
use std::collections::HashMap;

fn perf() -> Performance {
    Performance {
        cpu: 10.0, ram_total: 16 << 30, ram_free: 10 << 30, uptime_seconds: 5 * 3600, processes: 200, startup_apps: 5, system_free_percent: 50.0,
        system_free: 200 << 30,
    }
}
fn disk() -> DiskReport {
    DiskReport {
        device_id: "0".into(), name: "Samsung 980".into(), media: "SSD".into(), bus: "NVMe".into(), size: 512 << 30, health: "Healthy".into(),
        volumes: "C:".into(), system: true, reliability: None,
    }
}
fn input() -> HealthInput {
    HealthInput { disks: vec![disk()], events: SystemEvents { days: 30, readable: true, ..Default::default() }, performance: perf(), ..Default::default() }
}
fn keys(i: HealthInput) -> Vec<&'static str> {
    evaluate(&i).findings.iter().map(|f| f.key).collect()
}

#[test]
fn healthy_machine_scores_100() {
    let r = evaluate(&input());
    assert_eq!((r.score, r.grade), (100, "good"));
    assert!(r.findings.iter().all(|f| f.level >= Lv::Info));
}

#[test]
fn battery_wear_levels() {
    let b = |d, f| BatteryReport { present: true, design_mwh: d, full_mwh: f, ..Default::default() };
    for (full, pct, level) in [(45000, "90", Lv::Ok), (30000, "60", Lv::Warn), (20000, "40", Lv::Critical)] {
        let r = evaluate(&HealthInput { battery: b(Some(50000), Some(full)), ..input() });
        let f = r.findings.iter().find(|f| f.key.contains("Battery")).unwrap();
        assert_eq!(f.level, level);
        assert!(f.args.contains(&("pct", pct.to_string())));
    }
    // Không đọc được dung lượng thì không đánh giá; pin mới không vượt 100%.
    assert_eq!(b(None, None).health_percent(), None);
    assert!(!keys(HealthInput { battery: b(None, None), ..input() }).iter().any(|k| k.contains("Battery")));
    assert_eq!(b(Some(40000), Some(42000)).health_percent(), Some(100.0));
}

#[test]
fn failing_disk_is_critical_and_blocks_good_grade() {
    let r = evaluate(&HealthInput { disks: vec![DiskReport { health: "Unhealthy".into(), ..disk() }], ..input() });
    assert_eq!((r.findings[0].level, r.findings[0].key), (Lv::Critical, "Health_F_DiskUnhealthy"));
    assert_ne!(r.grade, "good");
}

#[test]
fn smart_wear_temperature_and_errors() {
    let with = |media: &str, r: DiskReliability| keys(HealthInput { disks: vec![DiskReport { media: media.into(), reliability: Some(r), ..disk() }], ..input() });
    let k = with("SSD", DiskReliability {
        temperature_c: Some(78), temperature_max_c: Some(80), wear_percent: Some(92), power_on_hours: Some(12000), read_errors_uncorrected: Some(3),
        write_errors_uncorrected: Some(0), ..Default::default()
    });
    for x in ["Health_F_DiskWorn", "Health_F_DiskHot", "Health_F_DiskErrors"] {
        assert!(k.contains(&x), "{x}");
    }
    // 55 °C bình thường với SSD nhưng nóng với HDD.
    let warm = DiskReliability { temperature_c: Some(55), ..Default::default() };
    assert!(!with("SSD", warm.clone()).iter().any(|k| k.starts_with("Health_F_DiskW")));
    assert!(with("HDD", warm).contains(&"Health_F_DiskWarm"));
}

#[test]
fn event_log_counts() {
    let r = evaluate(&HealthInput {
        events: SystemEvents { days: 30, blue_screens: 3, unexpected_shutdowns: 2, hardware_errors: 1, disk_errors: 0, readable: true }, ..input()
    });
    assert!(r.findings.iter().any(|f| f.key == "Health_F_Bsod" && f.level == Lv::Critical));
    assert!(!r.findings.iter().any(|f| f.key == "Health_F_Shutdowns")); // 1–2 lần là bình thường
    assert!(r.findings.iter().any(|f| f.key == "Health_F_Whea"));
    // Không đọc được nhật ký thì không trừ điểm.
    assert_eq!(evaluate(&HealthInput { events: Default::default(), ..input() }).score, 100);
}

#[test]
fn performance_findings_point_to_tabs() {
    let p = Performance {
        cpu: 30.0, ram_total: 4 << 30, ram_free: 200 << 20, uptime_seconds: 12 * 86400, processes: 300, startup_apps: 20, system_free_percent: 8.0,
        system_free: 10 << 30,
    };
    let r = evaluate(&HealthInput { disks: vec![DiskReport { media: "HDD".into(), ..disk() }], performance: p, ..input() });
    for k in ["Health_F_CFull", "Health_F_RamSmall", "Health_F_RamHigh", "Health_F_Uptime", "Health_F_Startup", "Health_F_SystemHdd"] {
        assert!(r.findings.iter().any(|f| f.key == k), "{k}");
    }
    assert_eq!(r.findings.iter().find(|f| f.key == "Health_F_CFull").unwrap().tab, Some("cleanup"));
    assert_eq!(r.findings[0].level, Lv::Critical); // nặng nhất lên đầu
    assert!((0..100).contains(&r.score));
}

#[test]
fn every_finding_key_has_a_translation() {
    mw_core::i18n::set_language("vi", "");
    let src = include_str!("../../src/health.rs");
    let mut n = 0;
    for k in src.split('"').filter(|x| x.starts_with("Health_") && !x.contains(' ')) {
        assert_ne!(mw_core::i18n::t(k), k);
        n += 1;
    }
    assert!(n > 20);
}

#[test]
fn ratings_and_levels() {
    assert_eq!([120.0, 520.0, 3200.0].map(rate_disk_speed), ["slow", "sata", "fast"]);
    assert_eq!([70.0, 88.0, 97.0].map(cpu_level), [Lv::Ok, Lv::Warn, Lv::Critical]);
}

#[test]
fn hot_cpu_and_gpu_become_findings_but_acpi_is_ignored() {
    let t = |source: &str, gpus| Some(ThermalSnapshot { cpu_c: Some(97.0), cpu_source: Some(source.into()), gpus, ..Default::default() });
    let gpu = GpuTemp { name: "RTX 3060".into(), core_c: Some(85.0), hot_spot_c: Some(98.0), memory_c: None };
    let k = keys(HealthInput { thermal: t("sensor", vec![gpu]), ..input() });
    assert!(k.contains(&"Health_F_CpuHot") && k.contains(&"Health_F_GpuWarm"));
    assert_eq!(evaluate(&HealthInput { thermal: t("acpi", vec![]), ..input() }).score, 100);
}

#[test]
fn heat_sources_group_by_name_and_include_gpu() {
    let p = |pid, name: &str, cpu| ProcessSample { pid, name: name.into(), cpu, ..Default::default() };
    let ps = [p(0, "Idle", 80.0), p(10, "chrome", 12.0), p(11, "chrome", 9.0), p(20, "game", 5.0), p(30, "notepad", 0.1)];
    let top = top_heat_sources(&ps, &HashMap::from([(20, 95.0), (11, 4.0)]), 5);
    assert_eq!(top.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["game", "chrome"]);
    assert_eq!((top[1].processes, top[1].cpu, top[1].gpu), (2, 21.0, 4.0));
}

#[test]
fn fragmentation_advice_depends_on_the_drive_type() {
    let f = |percent| Fragmentation { percent, ..Default::default() };
    assert_eq!(f(60).advice("SSD"), "ssd");
    assert_eq!((f(10).advice("HDD"), f(11).advice("HDD")), ("low", "high"));
    assert_eq!((f(3).advice("Unknown"), f(40).advice("")), ("low", "maybe"));
}
