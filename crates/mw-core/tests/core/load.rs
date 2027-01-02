use crate::*;
use chrono::TimeDelta;
use mw_core::load_history::*;
use mw_core::priority::{Level, PriorityOptions, ProcessSnapshot, decide};
use mw_core::processes::{AppGroup, ProcessKind};
use mw_core::storage::Database;
use mw_core::util::CiSet;
use std::collections::HashMap;

fn t0() -> Utc {
    at(2026, 12, 25, 12)
}
fn sec(n: i64) -> Utc {
    t0() + TimeDelta::seconds(n)
}
fn app(name: &str, cpu: f64, ram_mb: i64, max_threads: i32) -> LoadApp {
    LoadApp { name: name.into(), display: name.into(), processes: 1, cpu, ram: ram_mb << 20, threads: max_threads, max_threads, ..Default::default() }
}
fn a(name: &str, cpu: f64) -> LoadApp {
    app(name, cpu, 100, 20)
}
fn smp(s: i64, cpu: f64, apps: &[LoadApp]) -> LoadSample {
    LoadSample { at: sec(s), cpu, ram: 50.0, processes: 200, threads: 3000, apps: apps.to_vec(), ..Default::default() }
}
fn opt() -> LoadHistoryOptions {
    Default::default()
}

#[test]
fn cpu_overload_opens_after_sustain_and_names_the_culprit() {
    let mut t = IncidentTracker::default();
    let busy = [a("miner", 80.0), a("chrome", 10.0)];
    assert!(t.update(&smp(0, 20.0, &[a("chrome", 15.0)]), &opt()).is_empty());
    for s in [10, 20, 30] {
        assert!(t.update(&smp(s, 97.0, &busy), &opt()).is_empty());
    }
    let c = t.update(&smp(40, 97.0, &busy), &opt());
    let [(i, IncidentChange::Opened)] = &c[..] else { panic!("{c:?}") };
    assert_eq!((i.problem, i.start, i.peak, i.end), (LoadProblem::Cpu, sec(10), 97.0, None));
    assert_eq!(i.culprits[0].name, "miner");
}

#[test]
fn short_spike_is_not_an_incident() {
    let mut t = IncidentTracker::default();
    for s in [0, 10, 20, 30, 40, 50] {
        assert!(t.update(&smp(s, if s % 20 == 0 { 99.0 } else { 30.0 }, &[]), &opt()).is_empty());
    }
}

#[test]
fn incident_survives_short_dips_and_closes_after_recovery() {
    let mut t = IncidentTracker::default();
    for s in [0, 10, 20, 30] {
        t.update(&smp(s, 95.0, &[]), &opt());
    }
    assert_eq!(t.open().count(), 1);
    t.set_id(LoadProblem::Cpu, 7);
    assert!(t.update(&smp(40, 50.0, &[]), &opt()).is_empty());
    assert_eq!(t.update(&smp(50, 99.0, &[]), &opt())[0].1, IncidentChange::Updated); // đỉnh mới
    for s in [60, 70, 80, 90, 100] {
        assert!(t.update(&smp(s, 20.0, &[]), &opt()).is_empty());
    }
    let c = t.update(&smp(110, 20.0, &[]), &opt());
    assert_eq!((c[0].1, c[0].0.end, c[0].0.peak, c[0].0.id), (IncidentChange::Closed, Some(sec(50)), 99.0, 7));
    assert_eq!(t.open().count(), 0);
}

#[test]
fn heat_ram_and_threads_are_tracked_separately() {
    let mut t = IncidentTracker::default();
    let mut all = vec![];
    for s in [0, 10, 20, 30] {
        let mut x = smp(s, 60.0, &[a("game", 55.0), app("leaky", 1.0, 9000, 20), app("buggy", 1.0, 50, 8000)]);
        (x.ram, x.cpu_temp) = (95.0, Some(93.0));
        all.extend(t.update(&x, &opt()));
    }
    let mut names: Vec<_> = all.iter().map(|(i, _)| format!("{:?}:{}", i.problem, i.culprits[0].name)).collect();
    names.sort();
    assert_eq!(names, ["Heat:game", "Ram:leaky", "Threads:buggy"]);
    assert_eq!(all.iter().find(|x| x.0.problem == LoadProblem::Heat).unwrap().0.peak, 93.0);
}

#[test]
fn sleep_closes_the_incident_at_its_last_overloaded_sample() {
    let mut t = IncidentTracker::default();
    for s in [0, 10, 20, 30] {
        t.update(&smp(s, 95.0, &[]), &opt());
    }
    let c = t.update(&smp(8 * 3600, 95.0, &[]), &opt());
    assert_eq!((c.len(), c[0].1, c[0].0.end), (1, IncidentChange::Closed, Some(sec(30))));
    assert_eq!(t.open().count(), 0); // sau khi thức phải vượt ngưỡng đủ lâu mới tính lại
}

#[test]
fn stall_needs_a_long_gap_and_an_overloaded_machine() {
    let ram = LoadSample { ram: 95.0, ..smp(0, 10.0, &[]) };
    let disk = LoadSample { disk: 100.0, ..smp(60, 10.0, &[]) };
    assert!(is_stall(60.0, &ram, &smp(60, 10.0, &[])));
    assert!(is_stall(60.0, &smp(0, 10.0, &[]), &disk));
    assert!(!is_stall(60.0, &smp(0, 10.0, &[]), &smp(60, 10.0, &[]))); // Modern Standby
    assert!(!is_stall(15.0, &smp(0, 99.0, &[]), &smp(15, 99.0, &[])));
}

#[test]
fn summary_is_weighted_by_time_and_counts_absence_as_zero() {
    // 60 giây ở 10%, rồi hai lần ghi dày 10 giây ở 80% và vắng mặt.
    let sum = summarize(&[smp(0, 0.0, &[a("a", 10.0)]), smp(60, 0.0, &[app("a", 80.0, 500, 20)]), smp(70, 0.0, &[a("b", 5.0)])]);
    let x = sum.iter().find(|x| x.0.name == "a").unwrap();
    assert!((x.0.cpu - (10.0 * 60.0 + 80.0 * 10.0) / 80.0).abs() < 1e-9);
    assert_eq!((x.1, x.0.ram), (80.0, 500 << 20));
}

fn g(name: &str, kind: ProcessKind, cpu: f64, pid: u32) -> AppGroup {
    AppGroup { name: name.into(), path: None, kind, cpu, ram: 1 << 20, pids: vec![pid], io: 0.0, threads: 5, max_threads: 5 }
}

#[test]
fn top_apps_cover_each_resource_without_duplicates() {
    let mut groups: Vec<_> = (1..=20).map(|i| g(&format!("idle{i}"), ProcessKind::Background, 0.0, i)).collect();
    groups.push(g("cpu", ProcessKind::App, 70.0, 100));
    groups.push(AppGroup { ram: 8 << 30, ..g("ram", ProcessKind::App, 0.0, 102) });
    groups.push(AppGroup { threads: 9000, max_threads: 9000, ..g("leak", ProcessKind::System, 0.0, 103) });
    groups.push(g("gpu", ProcessKind::App, 0.0, 104));
    let top = top_apps(&groups, &HashMap::from([(104, 88.0)]), &|g| g.name.to_uppercase());
    assert_eq!(CiSet::new(top.iter().map(|x| &x.name)).len(), top.len());
    for n in ["cpu", "ram", "leak", "gpu"] {
        assert!(top.iter().any(|x| x.name == n), "{n}");
    }
    assert_eq!(top[0].display, "CPU");
    assert!(top.len() <= 22);
}

#[test]
fn guard_picks_only_heavy_background_user_apps() {
    use ProcessKind::*;
    let groups = [
        g("miner", Background, 60.0, 1), g("editor", App, 50.0, 2), g("Zalo", Background, 40.0, 3), g("svc", System, 40.0, 4),
        g("MsMpEng", Background, 40.0, 5), g("small", Background, 5.0, 6), g("hiddenapp", App, 20.0, 7),
    ];
    let p = pick_overloading(&groups, Some("EDITOR"), &CiSet::new(["zalo"]));
    assert_eq!(p.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["miner", "hiddenapp"]);
}

#[test]
fn overloading_app_is_lowered_even_when_top_used_or_feature_off_but_never_while_in_use() {
    let p = |pid, n: &str, foreground| ProcessSnapshot { pid, name: n.into(), current: Some(Level::Normal), foreground, cpu: 0.0, ram: 0, eco: false };
    let over = CiSet::new(["chrome"]);
    for enabled in [true, false] {
        let o = PriorityOptions { enabled, ..Default::default() };
        let d = decide(&[p(1, "chrome", false), p(2, "OneDrive", false)], &s(&["chrome"]), &o, false, &over);
        let c = d.iter().find(|x| x.name == "chrome").unwrap();
        assert_eq!((c.target, c.eco, c.reason), (Level::BelowNormal, true, "overload"));
        assert_eq!(d.iter().any(|x| x.name == "OneDrive"), enabled);
    }
    // Cửa sổ của app đang được dùng: tiến trình con cùng tên cũng không bị hạ.
    let d = decide(&[p(1, "chrome", true), p(3, "chrome", false)], &[], &Default::default(), false, &over);
    assert!(d.iter().all(|x| x.reason != "overload"));
}

#[test]
fn storage_round_trip_purge_and_unclean_run() {
    let t = TempDir::new();
    let path = format!("{}/data.db", t.path());
    let db = Database::open(&path).unwrap();
    assert!(db.start_run(t0()).unwrap().1);
    db.add_sample(&smp(0, 12.0, &[a("a", 5.0)]), true).unwrap();
    db.add_sample(&smp(10, 13.0, &[]), false).unwrap();
    let last = LoadSample { cpu_temp: Some(91.5), ram: 95.0, disk: 40.0, ..smp(7200, 99.0, &[app("b", 90.0, 2000, 40)]) };
    db.add_sample(&last, false).unwrap();
    let mut i = LoadIncident {
        id: 0, problem: LoadProblem::Heat, start: t0(), end: None, peak: 93.0, culprits: vec![a("b", 90.0)], throttled: s(&["B"]),
    };
    i.id = db.save_incident(&i).unwrap();
    assert_ne!(i.id, 0);
    i.peak = 96.0;
    db.save_incident(&i).unwrap();
    assert_eq!(db.incidents(t0()).unwrap(), [i]);
    assert_eq!(db.last_sample().unwrap(), Some(last.clone()));
    drop(db);

    // Mở lại mà phiên trước chưa đóng: máy/app đã bị tắt đột ngột.
    let db = Database::open(&path).unwrap();
    let (run, closed) = db.start_run(sec(3 * 3600)).unwrap();
    assert!(!closed);
    db.close_open_incidents(last.at).unwrap();
    assert_eq!(db.incidents(t0()).unwrap()[0].end, Some(last.at));
    db.stop_run(run, sec(4 * 3600)).unwrap();
    assert!(db.start_run(sec(5 * 3600)).unwrap().1);
    db.purge_load(t0() - TimeDelta::days(7), sec(3600)).unwrap(); // bỏ lần ghi dày đã cũ
    let day = sec(86400);
    assert_eq!(db.samples(t0(), day).unwrap().iter().map(|x| x.cpu).collect::<Vec<_>>(), [12.0, 99.0]);
    db.purge_load(day, day).unwrap();
    assert_eq!(db.first_sample_at().unwrap(), None);
    assert!(db.samples(t0(), day).unwrap().is_empty() && db.incidents(t0()).unwrap().is_empty());
}

/// Dữ liệu do bản .NET 0.14 ghi (Brotli, khoá PascalCase) vẫn đọc được.
#[test]
fn reads_app_lists_written_by_the_dotnet_version() {
    let t = TempDir::new();
    let path = format!("{}/data.db", t.path());
    drop(Database::open(&path).unwrap());
    let blob = include_bytes!("dotnet-apps.br");
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute(
        "INSERT INTO load_samples(keep, at_utc, cpu, ram, disk, processes, threads, apps) VALUES (1, 100, 5.0, 50.0, 0.0, 10, 100, ?)",
        [&blob[..]],
    )
    .unwrap();
    drop(c);
    let apps = Database::open(&path).unwrap().last_sample().unwrap().unwrap().apps;
    assert_eq!((apps[0].name.as_str(), apps[0].display.as_str(), apps[0].max_threads), ("chrome", "Google Chrome", 40));
}

#[test]
fn chart_zoom_keeps_point_under_cursor_and_stays_inside() {
    let all = ChartView { from: t0(), to: t0() + TimeDelta::hours(24) };
    // Phóng to gấp 4 quanh giữa: 9h – 15h.
    let v = all.zoom(all, 0.5, 0.25);
    assert_eq!(v, ChartView { from: t0() + TimeDelta::hours(9), to: t0() + TimeDelta::hours(15) });
    // Phóng quanh mép phải: mép phải giữ nguyên.
    let r = all.zoom(all, 1.0, 0.5);
    assert_eq!(r.to, all.to);
    assert_eq!(r.from, t0() + TimeDelta::hours(12));
    // Không hẹp hơn 10 phút, không rộng hơn khoảng đã tải.
    let tiny = v.zoom(all, 0.5, 0.0001);
    assert_eq!((tiny.to - tiny.from).num_seconds(), ChartView::MIN_SECS);
    assert_eq!(v.zoom(all, 0.3, 100.0), all);
    // Dời không ra ngoài.
    assert_eq!(v.pan(all, 10.0).to, all.to);
    assert_eq!(v.pan(all, -10.0).from, all.from);
    assert_eq!(v.pan(all, 0.5), ChartView { from: t0() + TimeDelta::hours(12), to: t0() + TimeDelta::hours(18) });
}

#[test]
fn chart_period_follows_the_view_into_the_past() {
    let h = |a: i64, b: i64| ChartView { from: t0() + TimeDelta::hours(a), to: t0() + TimeDelta::hours(b) };
    let all = h(0, 168);
    let day = h(144, 168);
    // Chưa phóng to vẫn kéo lùi được, dừng ở lần ghi cũ nhất.
    assert_eq!(day.follow(day.pan(all, -0.5)), h(132, 156));
    assert_eq!(day.follow(day.pan(all, -100.0)), h(0, 24));
    // Đang phóng to: trong khoảng thì khoảng đứng yên, ra ngoài thì dời theo vừa đủ.
    assert_eq!(day.follow(h(150, 152)), day);
    assert_eq!(day.follow(h(140, 142)), h(140, 164));
    assert_eq!(h(100, 124).follow(h(124, 126)), h(102, 126));
    // Phần tải thêm không vượt quá dữ liệu đang có.
    assert_eq!(day.widen(all, TimeDelta::hours(24)), h(120, 168));
    assert!(all.contains(day) && !day.contains(h(143, 150)));
    assert!(day.overlaps(h(0, 0).from, day.from) && !day.overlaps(h(0, 0).from, h(143, 143).to));
}
