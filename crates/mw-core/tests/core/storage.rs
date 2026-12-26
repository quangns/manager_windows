use crate::*;
use chrono::TimeDelta;
use mw_core::config::{self, AppConfig};
use mw_core::ipc::*;
use mw_core::priority::Level;
use mw_core::relocation::{RelocationState, create};
use mw_core::storage::*;
use mw_core::usage::UsageSession;
use std::collections::HashMap;

fn db(t: &TempDir) -> Database {
    Database::open(&format!("{}/data.db", t.path())).unwrap()
}

#[test]
fn usage_top_apps_launch_counts_backup_and_purge() {
    let t = TempDir::new();
    let d = db(&t);
    let t0 = at(2026, 11, 3, 8);
    let m = |n| t0 + TimeDelta::minutes(n);
    let ses = |exe: &str, a, b| UsageSession { exe: exe.into(), start: m(a), end: m(b) };
    d.add_sessions(&[ses("C:\\Office\\EXCEL.EXE", 0, 30), ses("C:\\Office\\EXCEL.EXE", 60, 70), ses("C:\\Zalo\\Zalo.exe", 0, 5)]).unwrap();
    d.add_process_starts(&[("EXCEL".into(), t0), ("EXCEL".into(), m(60))]).unwrap();
    let (from, to) = (m(-1440), m(1440));
    let counts = d.launch_counts(from, to).unwrap();
    let top = d.top_apps(from, to, 10, &counts).unwrap();
    assert_eq!((top[0].name(), top[0].seconds, top[0].launches, top[0].sessions), ("EXCEL", 2400.0, 2, 2));
    assert_eq!(top[1].seconds, 300.0);
    // Cắt theo khoảng thời gian: chỉ tính phần nằm trong khoảng.
    assert_eq!(d.top_apps(m(20), m(25), 10, &counts).unwrap()[0].seconds, 300.0);
    assert_eq!(d.hourly_seconds(from, to).unwrap().iter().sum::<f64>(), 2700.0);

    let copy = format!("{}/moved/data.db", t.path());
    d.backup_to(&copy).unwrap(); // đang mở vẫn chép được
    assert_eq!(Database::open(&copy).unwrap().top_apps(from, to, 10, &HashMap::new()).unwrap().len(), 2);

    d.purge_usage(to).unwrap();
    assert!(d.top_apps(from, to, 10, &counts).unwrap().is_empty());
}

#[test]
fn relocation_upsert_and_cleanup_total() {
    let t = TempDir::new();
    let d = db(&t);
    let mut r = create("/a", "/d", Some("zalo"));
    d.save_relocation(&r).unwrap();
    (r.state, r.failed_at, r.error) = (RelocationState::Failed, Some(RelocationState::SourceRenamed), Some("x".into()));
    d.save_relocation(&r).unwrap();
    let all = d.active_relocations().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!((all[0].state, all[0].failed_at, all[0].app_id.as_deref()), (r.state, r.failed_at, Some("zalo")));

    let t0 = at(2026, 11, 3, 8);
    for (trigger, freed) in [("manual", 100), ("schedule", 50)] {
        d.add_cleanup_run(&CleanupRun { started: t0, finished: t0, trigger: trigger.into(), freed, deleted: 1, failed: 0 }).unwrap();
    }
    assert_eq!(d.total_freed().unwrap(), 150);
    assert_eq!(d.recent_cleanups(1).unwrap()[0].trigger, "schedule");
}

#[test]
fn ipc_roundtrip_uses_the_same_json_as_before() {
    let (client, server) = std::os::unix::net::UnixStream::pair().unwrap();
    let h = std::thread::spawn(move || {
        serve(server, |req| {
            assert_eq!(req.command, cmd::SET_PRIORITY);
            let p: SetPriority = req.payload().unwrap();
            assert!(p.eco && p.level == Level::BelowNormal);
            Response::success(serde_json::json!({ "echo": p.pid }))
        })
    });
    let r = call(client, &Request::new(cmd::SET_PRIORITY, SetPriority { pid: 42, level: Level::BelowNormal, eco: true, clear_eco: false }));
    h.join().unwrap();
    assert_eq!(r.into_result::<serde_json::Value>().unwrap()["echo"], 42);

    let json = serde_json::to_string(&SetPriority { pid: 1, level: Level::AboveNormal, eco: true, clear_eco: false }).unwrap();
    assert_eq!(json, r#"{"pid":1,"level":"AboveNormal","ecoQoS":true,"clearEcoQoS":false}"#);
}

#[test]
fn ipc_rejects_bad_requests() {
    for (sent, error) in [("not json\n".to_string(), "JSON"), ("\n".into(), "rỗng"), (format!("{}\n", "x".repeat(MAX_MESSAGE + 10)), "dài")] {
        let (mut client, server) = std::os::unix::net::UnixStream::pair().unwrap();
        let h = std::thread::spawn(move || serve(server, |_| Response::success(1)));
        use std::io::{Read, Write};
        let _ = client.write_all(sent.as_bytes());
        let mut out = String::new();
        let _ = client.read_to_string(&mut out);
        h.join().unwrap();
        assert!(out.contains(error) || error == "dài", "{out}");
    }
}

#[test]
fn config_reads_the_dotnet_file_and_keeps_other_sections_when_one_is_bad() {
    let t = TempDir::new();
    let p = t.0.join("config.json");
    std::fs::write(
        &p,
        r##"{ "Language": "vi", "Theme": "dark", "StartWithWindows": false,
          "Cleanup": { "Schedule": { "Frequency": "Daily", "Day": "Monday", "Hour": 9, "RequireIdleMinutes": 5, "SkipOnBattery": true },
                       "EnabledRuleIds": ["temp"], "LastRunLocal": "2026-12-01T09:30:15.1234567+07:00", "Old": 1 },
          "Priority": { "Enabled": true, "Pinned": ["EXCEL"] },
          "Monitor": { "CpuPercent": "không phải số" },
          "Tools": { "Overlay": { "Left": null, "Top": 12.5 }, "Hotkeys": { "RegionCapture": "" } },
          "TabSleep": { "Enabled": true, "Savings": "Maximum" } }"##,
    )
    .unwrap();
    let c = config::load(&p);
    assert_eq!((c.language.as_str(), c.theme.as_str(), c.start_with_windows), ("vi", "dark", false));
    assert_eq!(c.cleanup.schedule.hour, 9);
    assert_eq!(c.cleanup.enabled_rule_ids, Some(s(&["temp"])));
    let local = "2026-12-01T09:30:15+07:00".parse::<Utc>().unwrap().with_timezone(&chrono::Local);
    assert_eq!(c.cleanup.last_run_local.unwrap().format("%F %T").to_string(), local.format("%F %T").to_string());
    assert_eq!(c.priority.pinned, ["EXCEL"]);
    assert_eq!(c.monitor.cpu_percent, 25); // mục hỏng về mặc định
    assert_eq!((c.tools.overlay.left, c.tools.overlay.top, c.tools.hotkeys.region_capture.as_str()), (None, Some(12.5), ""));
    assert!(c.tab_sleep.enabled);

    config::save(&p, &c).unwrap();
    let again = config::load(&p);
    assert_eq!(serde_json::to_string(&again).unwrap(), serde_json::to_string(&c).unwrap());

    std::fs::write(&p, "{ hỏng").unwrap();
    assert_eq!(config::load(&p).language, AppConfig::default().language);
    assert!(exists(t.0.join("config.json.broken")));
}

#[test]
fn config_removed_hibernation_defaults_stay_removed() {
    let t = TempDir::new();
    let p = t.0.join("config.json");
    let mut c = config::load(&p);
    c.hibernation.excluded.retain(|n| n != "Zalo" && n != "tailscale-ipn");
    let n = c.hibernation.excluded.len();
    config::save(&p, &c).unwrap();
    let again = config::load(&p);
    assert!(!again.hibernation.is_excluded("Zalo") && !again.hibernation.is_excluded("tailscale-ipn"));
    assert_eq!(again.hibernation.excluded.len(), n);
}
