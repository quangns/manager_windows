use crate::*;
use chrono::{NaiveDate, NaiveDateTime, TimeDelta};
use mw_core::excel::{self, ExcelEnvironment, ExcelOptions, analyze, cells_in_range};
use mw_core::hibernation::{self, *};
use mw_core::lag::{self, LagResource};
use mw_core::leftovers::{self, *};
use mw_core::priority::{self, *};
use mw_core::processes::*;
use mw_core::restart::{self, LaunchCommand, LaunchInfo};
use mw_core::schedule::*;
use mw_core::usage::UsageAggregator;
use mw_core::util::*;
use std::collections::HashMap;
use std::io::Write;

const WIN: &str = r"C:\Windows";

fn t0() -> Utc {
    at(2026, 11, 3, 8)
}
fn sec(n: i64) -> Utc {
    t0() + TimeDelta::seconds(n)
}
fn mins(n: i64) -> Utc {
    t0() + TimeDelta::minutes(n)
}

// ---------- Thời gian dùng ----------

#[test]
fn consecutive_samples_form_sessions_and_idle_closes_them() {
    let mut a = UsageAggregator::new(2);
    for i in 0..5 {
        a.sample(sec(i * 2), Some("C:\\excel.exe"), false);
    }
    a.sample(sec(10), Some("C:\\zalo.exe"), false);
    a.sample(sec(12), Some("C:\\zalo.exe"), false);
    a.sample(sec(14), Some("C:\\zalo.exe"), true);
    a.sample(sec(16), Some("C:\\zalo.exe"), true);
    let v: Vec<i64> = a.drain().iter().map(|s| (s.end - s.start).num_seconds()).collect();
    assert_eq!(v, [10, 4]);
    assert!(a.drain().is_empty());
    // Máy ngủ 30 phút: tách phiên.
    a.sample(t0(), Some("a.exe"), false);
    a.sample(mins(30), Some("a.exe"), false);
    a.close();
    assert_eq!(a.drain().iter().map(|s| (s.end - s.start).num_seconds()).collect::<Vec<_>>(), [2, 2]);
}

// ---------- Ưu tiên CPU ----------

fn p(name: &str) -> ProcessSnapshot {
    ProcessSnapshot { pid: name.len() as u32, name: name.into(), current: Some(Level::Normal), foreground: false, cpu: 0.0, ram: 0, eco: false }
}
fn pol(all: &[ProcessSnapshot], top: &[&str], o: &PriorityOptions, heavy: bool) -> Vec<Decision> {
    priority::decide(all, &s(top), o, heavy, &CiSet::default())
}
fn target(d: &[Decision], name: &str) -> Option<Level> {
    d.iter().find(|x| x.name == name).map(|x| x.target)
}

#[test]
fn pinned_and_top_used_get_above_normal_background_gets_throttled() {
    let o = PriorityOptions { pinned: s(&["EXCEL"]), top_used_count: 1, background: s(&["OneDrive"]), ..Default::default() };
    let d = pol(&["EXCEL", "Zalo", "chrome", "OneDrive", "notepad"].map(p), &["Zalo", "chrome"], &o, false);
    assert_eq!((target(&d, "EXCEL"), target(&d, "Zalo")), (Some(Level::AboveNormal), Some(Level::AboveNormal)));
    assert_eq!((target(&d, "chrome"), target(&d, "notepad")), (None, None));
    let od = d.iter().find(|x| x.name == "OneDrive").unwrap();
    assert!(od.target == Level::BelowNormal && od.eco);
    assert!(d.iter().filter(|x| x.target > Level::Normal).all(|x| !x.eco)); // nâng ưu tiên không đụng EcoQoS
}

#[test]
fn never_touches_protected_or_inaccessible_processes() {
    let o = PriorityOptions { pinned: s(&["lsass", "csrss", "app"]), allow_high: true, ..Default::default() };
    assert!(pol(&[p("lsass"), p("csrss"), ProcessSnapshot { current: None, ..p("app") }], &[], &o, false).is_empty());
}

#[test]
fn high_requires_opt_in_and_disabled_policy_does_nothing() {
    let o = |allow_high, enabled| PriorityOptions { pinned: s(&["EXCEL"]), allow_high, enabled, ..Default::default() };
    assert_eq!(target(&pol(&[p("EXCEL")], &[], &o(false, true), false), "EXCEL"), Some(Level::AboveNormal));
    assert_eq!(target(&pol(&[p("EXCEL")], &[], &o(true, true), false), "EXCEL"), Some(Level::High));
    assert!(pol(&[p("EXCEL")], &["EXCEL"], &o(true, false), true).is_empty());
}

#[test]
fn excel_heavy_throttles_browsers_except_foreground_and_pinned() {
    let o = PriorityOptions { top_used_count: 0, ..Default::default() };
    let d = pol(&[p("EXCEL"), p("chrome"), ProcessSnapshot { foreground: true, ..p("msedge") }], &[], &o, true);
    assert_eq!((target(&d, "EXCEL"), target(&d, "chrome"), target(&d, "msedge")), (Some(Level::AboveNormal), Some(Level::BelowNormal), None));
    let o = PriorityOptions { top_used_count: 2, pinned: s(&["Zalo"]), ..Default::default() };
    let d = pol(&["EXCEL", "chrome", "Zalo"].map(p), &["chrome", "Zalo"], &o, true);
    assert_eq!((target(&d, "chrome"), target(&d, "Zalo")), (Some(Level::BelowNormal), Some(Level::AboveNormal)));
}

#[test]
fn choice_moves_app_between_lists_without_duplicates() {
    let mut o = PriorityOptions { pinned: s(&["EXCEL"]), background: s(&["OneDrive", "chrome"]), ..Default::default() };
    o.set_choice("chrome.exe", AppChoice::Priority);
    o.set_choice("chrome", AppChoice::Priority);
    assert_eq!(o.choice("Chrome"), AppChoice::Priority);
    assert!(!contains_ci(&o.background, "chrome") && o.pinned.len() == 2);
    // Ghim chrome thì khi Excel nặng chrome vẫn được ưu tiên.
    assert_eq!(target(&pol(&[p("chrome")], &[], &o, true), "chrome"), Some(Level::AboveNormal));
    o.set_choice("EXCEL", AppChoice::Normal);
    o.set_choice("Zalo", AppChoice::Background);
    assert_eq!((o.choice("excel"), o.choice("zalo")), (AppChoice::Normal, AppChoice::Background));
}

#[test]
fn never_boosts_processes_the_app_put_in_background_itself() {
    // Trình duyệt tự hạ tab nền xuống Idle (+EcoQoS). Nâng chúng lên là phá cơ chế tiết kiệm CPU của trình duyệt.
    let o = PriorityOptions { top_used_count: 1, pinned: s(&["Zalo"]), ..Default::default() };
    let tab = |pid, cur, eco| ProcessSnapshot { pid, current: Some(cur), eco, ..p("chrome") };
    let all = [
        tab(1, Level::Normal, false), tab(2, Level::Idle, true), tab(3, Level::Normal, true), tab(4, Level::BelowNormal, false),
        ProcessSnapshot { current: Some(Level::Idle), ..p("Zalo") },
    ];
    let d = pol(&all, &["chrome"], &o, false);
    assert_eq!(d.iter().map(|x| x.pid).collect::<Vec<_>>(), [1]);
}

// ---------- Lịch dọn ----------

fn local(d: u32, h: u32, m: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 11, d).unwrap().and_hms_opt(h, m, 0).unwrap()
}

#[test]
fn weekly_schedule_due_after_slot_and_runs_once() {
    let c = Schedule { frequency: Frequency::Weekly, day: Day::Sunday, hour: 12, require_idle_minutes: 10, ..Default::default() };
    let last = Some(local(1, 12, 0) - TimeDelta::days(7) + TimeDelta::minutes(5)); // 1/11/2026 là Chủ nhật
    assert!(!c.is_due(last, local(1, 11, 59), 60.0, false));
    assert!(c.is_due(last, local(1, 12, 1), 60.0, false));
    assert!(!c.is_due(Some(local(1, 12, 1)), local(1, 15, 0), 60.0, false));
    assert!(c.is_due(last, local(3, 12, 0), 60.0, false)); // lỡ mốc vì tắt máy: chạy bù
}

#[test]
fn schedule_requires_idle_and_ac_power() {
    let c = Schedule { frequency: Frequency::Daily, hour: 0, require_idle_minutes: 10, skip_on_battery: true, ..Default::default() };
    let now = local(3, 15, 0);
    assert!(!c.is_due(None, now, 2.0, false));
    assert!(!c.is_due(None, now, 20.0, true));
    assert!(c.is_due(None, now, 20.0, false));
    assert!(!Schedule { frequency: Frequency::Off, ..c }.is_due(None, now, 99.0, false));
}

// ---------- Excel ----------

fn make_xlsx(t: &TempDir, rows: usize, dimension: &str, styles: u32, external: bool) -> String {
    let path = format!("{}/book.xlsx", t.path());
    let mut z = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    let mut add = |name: &str, content: &str| {
        z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(content.as_bytes()).unwrap();
    };
    let ns = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let rns = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    add("xl/workbook.xml", &format!(r#"<workbook xmlns="{ns}" xmlns:r="{rns}"><sheets><sheet name="Data" sheetId="1" r:id="rId1"/></sheets><calcPr calcMode="auto"/></workbook>"#));
    add("xl/_rels/workbook.xml.rels", r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="ws" Target="worksheets/sheet1.xml"/></Relationships>"#);
    let body: String = (1..=rows).map(|i| format!(r#"<row r="{i}"><c r="A{i}"><f>INDIRECT("B{i}")</f><v>1</v></c><c r="B{i}"><v>2</v></c></row>"#)).collect();
    add("xl/worksheets/sheet1.xml", &format!(r#"<worksheet xmlns="{ns}"><dimension ref="{dimension}"/><sheetData>{body}</sheetData><conditionalFormatting sqref="A1"/></worksheet>"#));
    add("xl/styles.xml", &format!(r#"<styleSheet xmlns="{ns}"><cellXfs count="{styles}"/></styleSheet>"#));
    if external {
        add("xl/externalLinks/externalLink1.xml", "<externalLink/>");
    }
    z.finish().unwrap();
    path
}

#[test]
fn excel_counts_cells_formulas_and_volatile_functions() {
    let t = TempDir::new();
    let r = analyze(&make_xlsx(&t, 150, "A1:B150", 10, false), &Default::default(), &ct()).unwrap();
    assert!(r.parsed, "{:?}", r.parse_error);
    let x = &r.sheets[0];
    assert_eq!((r.sheets.len(), x.name.as_str()), (1, "Data"));
    assert_eq!((x.cells, x.formulas, x.volatile, x.conditional_formats, x.dimension_cells), (300, 150, 150, 1, 300));
    assert!(r.suggestions.iter().any(|s| s.code == "VolatileFormulas"));
}

#[test]
fn excel_detects_ghost_range_styles_and_external_links() {
    let t = TempDir::new();
    let env = ExcelEnvironment { office_64bit: Some(false), free_memory_percent: Some(8.0) };
    let r = analyze(&make_xlsx(&t, 2, "A1:XFD1048576", 60000, true), &env, &ct()).unwrap();
    let codes: Vec<_> = r.suggestions.iter().map(|s| s.code).collect();
    for c in ["GhostUsedRange", "TooManyStyles", "ExternalLinks", "LowMemory"] {
        assert!(codes.contains(&c), "{c}");
    }
    assert!(!codes.contains(&"Office32Bit")); // file nhỏ thì không cần 64-bit
    let old = analyze(&t.file("old.xls", 1000, None), &Default::default(), &ct()).unwrap();
    assert!(!old.parsed && old.suggestions.iter().any(|s| s.code == "OldXlsFormat"));
}

#[test]
fn excel_ranges_heavy_and_translations() {
    for (r, n) in [("A1:B2", 4), ("$A$1:$C$10", 30), ("A1", 1), ("A1:XFD1048576", 16384 * 1048576)] {
        assert_eq!(cells_in_range(r), n, "{r}");
    }
    let o = ExcelOptions::default();
    assert!(o.is_heavy(Some(40 << 20), 0, 0.0) && o.is_heavy(None, 2000 << 20, 0.0));
    assert!(!o.is_heavy(Some(1 << 20), 200 << 20, 90.0));
    assert!(!ExcelOptions { enabled: false, ..o }.is_heavy(Some(40 << 20), 0, 0.0));
    assert_eq!(excel::LARGE_FILE, 30 << 20);
}

// ---------- Gộp tiến trình, cảnh báo, chẩn đoán lag ----------

fn smp(pid: u32, name: &str, window: bool, cpu: f64, ram: i64) -> ProcessSample {
    ProcessSample { pid, name: name.into(), path: Some(format!("C:\\Program Files\\{name}\\{name}.exe")), session: 1, has_window: window, cpu, ram, ..Default::default() }
}
fn grp(name: &str, kind: ProcessKind, cpu: f64, ram: i64, io: f64) -> AppGroup {
    AppGroup { name: name.into(), path: None, kind, cpu, ram, pids: vec![1], io, threads: 0, max_threads: 0 }
}
fn bg(name: &str, cpu: f64) -> AppGroup {
    grp(name, ProcessKind::Background, cpu, 0, 0.0)
}

#[test]
fn groups_by_name_and_classifies() {
    let sys = |pid, name: &str, session| ProcessSample { path: Some(format!("C:\\Windows\\System32\\{name}.exe")), session, ..smp(pid, name, false, 0.0, 0) };
    let all = [
        ProcessSample { io: 1000.0, ..smp(1, "chrome", true, 5.0, 100) }, ProcessSample { io: 500.0, ..smp(2, "chrome", false, 10.0, 300) },
        smp(3, "Chrome", false, 1.0, 50), smp(4, "OneDrive", false, 2.0, 80), sys(5, "svchost", 0), sys(6, "RuntimeBroker", 1),
    ];
    let groups = group(&all, 1, WIN);
    let f = |n: &str| groups.iter().find(|g| eq_ci(&g.name, n)).unwrap();
    let c = f("chrome");
    assert_eq!((c.cpu, c.ram, c.io, c.kind, c.pids.clone()), (16.0, 450, 1500.0, ProcessKind::App, vec![1, 2, 3]));
    assert_eq!([f("OneDrive").kind, f("svchost").kind, f("RuntimeBroker").kind], [ProcessKind::Background, ProcessKind::System, ProcessKind::System]);
}

#[test]
fn alerts_only_after_sustained_usage_then_respects_cooldown() {
    let o = MonitorOptions::default();
    let mut t = BackgroundAlerts::default();
    let mut up = |cpu, s| t.update(&[bg("Updater", cpu)], sec(s), &o).len();
    assert_eq!([up(40.0, 0), up(40.0, 30), up(40.0, 60), up(40.0, 600), up(40.0, 1861)], [0, 0, 1, 0, 1]);
    let mut t = BackgroundAlerts::default(); // hạ xuống giữa chừng: tính lại từ đầu
    let mut up = |cpu, s| t.update(&[bg("Indexer", cpu)], sec(s), &o).len();
    assert_eq!([up(80.0, 0), up(2.0, 40), up(80.0, 70), up(80.0, 130)], [0, 0, 0, 1]);
}

#[test]
fn alerts_ignore_apps_with_windows_ignored_list_and_disabled() {
    let o = MonitorOptions { cpu_percent: 10, sustain_seconds: 0, ignored: s(&["Backup"]), ..Default::default() };
    let all = [
        grp("Excel", ProcessKind::App, 90.0, 0, 0.0), bg("Backup", 90.0), grp("svchost", ProcessKind::System, 90.0, 0, 0.0),
        grp("Sync", ProcessKind::Background, 5.0, 2000 << 20, 0.0),
    ];
    let a = BackgroundAlerts::default().update(&all, t0(), &o);
    assert_eq!((a.len(), a[0].name.as_str(), a[0].cpu_over), (1, "Sync", false));
    assert!(BackgroundAlerts::default().update(&[bg("Sync", 99.0)], t0(), &MonitorOptions { alerts_enabled: false, ..o }).is_empty());
}

#[test]
fn lag_diagnosis_names_busiest_resource_and_its_top_apps() {
    use ProcessKind::*;
    let groups = [
        grp("svchost", System, 0.0, 0, 40e6), grp("OneDrive", Background, 0.0, 0, 8e6), grp("chrome", App, 30.0, 3_000_000_000, 500.0),
        grp("EXCEL", App, 60.0, 1_000_000_000, 2e6), grp("notepad", App, 0.0, 0, 2048.0),
    ];
    let names = |c: &lag::LagCause| c.top.iter().map(|g| g.name.clone()).collect::<Vec<_>>();
    let c = lag::analyze(92.0, 97.0, 70.0, &groups, Some("C:"));
    assert_eq!(c.iter().map(|x| x.resource).collect::<Vec<_>>(), [LagResource::Disk, LagResource::Cpu]);
    assert_eq!(c[0].detail.as_deref(), Some("C:"));
    assert_eq!(names(&c[0]), ["svchost", "OneDrive", "EXCEL"]);
    assert_eq!(names(&c[1]), ["EXCEL", "chrome"]);

    assert!(lag::analyze(40.0, 20.0, 60.0, &[bg("chrome", 40.0)], None).is_empty());
    let c = lag::analyze(10.0, 10.0, 95.0, &[grp("a", App, 0.0, 10, 0.0), grp("b", App, 0.0, 30, 0.0)], None);
    assert_eq!((c.len(), c[0].resource, names(&c[0])[0].as_str()), (1, LagResource::Memory, "b"));
    // Phần CPU không thuộc tiến trình nào; chênh vài % do lệch thời điểm đo thì không báo.
    assert_eq!(lag::analyze(91.0, 0.0, 50.0, &[bg("tar", 13.0), bg("Telegram", 4.0)], None)[0].unattributed, 74.0);
    assert_eq!(lag::analyze(91.0, 0.0, 50.0, &[bg("tar", 85.0)], None)[0].unattributed, 0.0);
}

#[test]
fn hot_process_uses_hysteresis() {
    assert_eq!([is_hot(false, 4.9), is_hot(false, 5.0), is_hot(true, 3.0), is_hot(true, 1.9)], [false, true, true, false]);
}

// ---------- Mở lại app ----------

#[test]
fn splits_command_line() {
    for (cmd, exe, args) in [
        (r#""C:\Program Files\Google\Chrome\chrome.exe" --profile-directory="Profile 1""#, r"C:\Program Files\Google\Chrome\chrome.exe", r#"--profile-directory="Profile 1""#),
        (r"C:\Windows\system32\notepad.exe C:\a b.txt", r"C:\Windows\system32\notepad.exe", r"C:\a b.txt"),
        (r"C:\Program Files\App X\app.exe", r"C:\Program Files\App X\app.exe", ""),
        ("explorer.exe", "explorer.exe", ""),
        (r#""C:\x\EXCEL.EXE""#, r"C:\x\EXCEL.EXE", ""),
    ] {
        assert_eq!(restart::split(cmd), LaunchCommand { exe: exe.into(), args: args.into() });
    }
}

#[test]
fn restarts_only_root_processes() {
    let i = |pid, parent, cmd: Option<&str>, path: Option<&str>| LaunchInfo { pid, parent, command_line: cmd.map(String::from), path: path.map(String::from) };
    let exe = Some(r"C:\Chrome\chrome.exe");
    let c = r#""C:\Chrome\chrome.exe""#;
    let plan = restart::plan(&[
        i(100, 50, Some(c), exe), i(101, 100, Some(&format!("{c} --type=renderer")), exe), i(103, 101, Some(&format!("{c} --type=utility")), exe),
    ]);
    assert_eq!(plan, [LaunchCommand { exe: r"C:\Chrome\chrome.exe".into(), args: "".into() }]);
    let plan = restart::plan(&[i(7, 1, None, Some(r"C:\App\app.exe")), i(8, 2, Some(""), None)]);
    assert_eq!(plan, [LaunchCommand { exe: r"C:\App\app.exe".into(), args: "".into() }]);
}

// ---------- Tiến trình sót ----------

const SELF: u32 = 999;

fn pi(pid: u32, parent: u32, name: &str, age_min: i64, ram_mb: i64) -> ProcInfo {
    ProcInfo {
        pid, parent, name: name.into(), path: Some(format!("C:\\Apps\\{name}.exe")), session: 1, start: Some(mins(-age_min)), cpu_seconds: 60.0,
        ram: ram_mb << 20, ..Default::default()
    }
}
fn det(all: &[ProcInfo], last_window: &[(&str, i64)], keep: &[&str]) -> Vec<LeftoverGroup> {
    let m: HashMap<String, Utc> = last_window.iter().map(|(n, min)| (n.to_lowercase(), mins(-min))).collect();
    leftovers::detect(all, 1, SELF, t0(), &Default::default(), WIN, Some(&m), &CiSet::new(keep))
}

#[test]
fn app_running_after_its_window_closed_is_reported_once() {
    let mut chrome = vec![pi(10, 0, "chrome", 300, 90)];
    chrome.extend((11..17).map(|i| pi(i, 10, "chrome", 300, 60)));
    let g = det(&chrome, &[], &[]);
    assert_eq!((g.len(), g[0].reasons, g[0].pids.len(), g[0].ram), (1, reason::WINDOW_CLOSED, 7, 450 << 20));
    chrome[0].has_window = true;
    assert!(det(&chrome, &[], &[]).is_empty()); // còn cửa sổ: đang dùng

    let code = [pi(20, 0, "Code", 120, 300), pi(21, 20, "Code", 120, 200)];
    assert!(det(&code, &[], &[]).is_empty()); // chưa từng thấy cửa sổ, không phải trình duyệt
    assert!(det(&code, &[("Code", 2)], &[]).is_empty()); // vừa đóng 2 phút
    assert_eq!(det(&code, &[("code", 30)], &[])[0].reasons, reason::WINDOW_CLOSED);
    assert!(det(&[pi(40, 0, "msedge", 2, 200)], &[], &[]).is_empty()); // vừa tự chạy lúc đăng nhập
}

#[test]
fn tray_apps_small_apps_and_windows_components_are_not_reported_as_closed() {
    let host = ProcInfo { path: Some(r"C:\Windows\SystemApps\x\SearchHost.exe".into()), ..pi(32, 0, "SearchHost", 120, 300) };
    let all = [pi(30, 0, "Zalo", 120, 400), pi(31, 0, "Tiny", 120, 40), host];
    assert!(det(&all, &[("Zalo", 60), ("Tiny", 60), ("SearchHost", 60)], &["Zalo"]).is_empty());
}

#[test]
fn auto_stop_only_picks_enabled_kinds_and_never_the_protected_lists() {
    use reason::*;
    let g = |name: &str, reasons| LeftoverGroup { name: name.into(), path: None, reasons, pids: vec![1], ram: 200 << 20, oldest: None };
    let groups = [
        g("idleapp", IDLE_BACKGROUND), g("chrome", WINDOW_CLOSED), g("hung", NOT_RESPONDING | IDLE_BACKGROUND), g("Zalo", IDLE_BACKGROUND),
        g("node", ORPHAN), g("skipme", IDLE_BACKGROUND),
    ];
    let names = |idle, closed| {
        let o = LeftoverOptions { ignored: s(&["SkipMe"]), auto_stop_idle: idle, auto_stop_closed: closed, ..Default::default() };
        auto_stop_targets(&groups, &o, &CiSet::new(["zalo"])).iter().map(|g| g.name.clone()).collect::<Vec<_>>()
    };
    assert!(names(false, false).is_empty());
    assert_eq!(names(true, false), ["idleapp"]);
    assert_eq!(names(true, true), ["idleapp", "chrome"]);
    assert_eq!(names(false, true), ["chrome"]);
    let d = LeftoverOptions::default();
    assert!(!d.auto_stop_idle && !d.auto_stop_closed);
}

#[test]
fn finds_orphans_and_reused_parent_pid() {
    let win = |x: ProcInfo| ProcInfo { has_window: true, ..x };
    let conhost = ProcInfo { path: Some(r"C:\Windows\System32\conhost.exe".into()), ..pi(40, 888, "conhost", 120, 50) };
    let r = det(
        &[
            win(pi(10, 1, "explorer", 600, 50)), win(pi(20, 10, "Code", 120, 50)), pi(21, 20, "node", 120, 50), pi(30, 777, "node", 120, 300),
            pi(31, 777, "node", 120, 200), conhost,
        ],
        &[],
        &[],
    );
    let node = r.iter().find(|g| g.name == "node").unwrap();
    assert_eq!((node.pids.clone(), node.reasons, node.ram), (vec![30, 31], reason::ORPHAN, 500 << 20));
    assert_eq!(r.len(), 2);
    // PID 50 giờ là tiến trình mới chạy 5 phút trước, còn con đã chạy 2 giờ: cha thật đã thoát.
    let r = det(&[win(pi(50, 10, "notepad", 5, 50)), pi(60, 50, "helper", 120, 50)], &[], &[]);
    assert_eq!((r.len(), r[0].name.as_str()), (1, "helper"));
}

#[test]
fn leftovers_skip_young_windowed_protected_other_session_self_and_ignored() {
    let all = [
        pi(1, 500, "setup", 3, 50), ProcInfo { has_window: true, ..pi(2, 500, "Spotify", 120, 50) }, pi(3, 500, "svchost", 120, 50),
        ProcInfo { session: 2, ..pi(4, 500, "remote", 120, 50) }, pi(SELF, 500, "ManagerWindows.App", 120, 50), pi(5, 500, "OneDrive", 120, 50),
        pi(6, 0, "Idle-root", 120, 50),
    ];
    let o = LeftoverOptions { ignored: s(&["OneDrive"]), ..Default::default() };
    assert!(leftovers::detect(&all, 1, SELF, t0(), &o, WIN, None, &CiSet::default()).is_empty());
}

#[test]
fn flags_hung_windows_and_idle_background_hogs() {
    let idle = |pid, name: &str, cpu_seconds, ram| ProcInfo { cpu_seconds, ..pi(pid, 10, name, 300, ram) };
    let r = det(
        &[
            ProcInfo { has_window: true, ..pi(10, 1, "explorer", 600, 50) },
            ProcInfo { has_window: true, hung: true, ..pi(70, 10, "EXCEL", 2, 50) }, // treo: báo cả khi mới chạy
            idle(80, "Updater", 1.0, 400), idle(81, "Busy", 3000.0, 400), idle(82, "Small", 1.0, 20),
            ProcInfo { path: Some(r"C:\Windows\System32\SysHelper.exe".into()), ..idle(83, "SysHelper", 1.0, 400) },
        ],
        &[],
        &[],
    );
    let v: Vec<_> = r.iter().map(|g| (g.name.as_str(), g.reasons)).collect();
    assert_eq!(v, [("EXCEL", reason::NOT_RESPONDING), ("Updater", reason::IDLE_BACKGROUND)]);
}

// ---------- Ngủ đông ----------

fn cand(name: &str) -> Candidate {
    Candidate { name: name.into(), pids: vec![1], has_window: true, ram: 300 << 20, ..Default::default() }
}

#[test]
fn only_idle_quiet_apps_are_hibernated() {
    use Verdict::*;
    let o = HibernationOptions::default();
    let v = |c: Candidate, idle: i64| hibernation::decide(&c, idle * 60, &o, false);
    assert_eq!(v(cand("EXCEL"), 30), Hibernate);
    assert_eq!(v(cand("EXCEL"), 10), InUse);
    assert_eq!(v(Candidate { foreground: true, ..cand("EXCEL") }, 30), InUse);
    assert_eq!(v(cand("Zalo"), 30), Excluded); // sẽ không nhận tin nhắn
    assert_eq!(v(Candidate { playing_audio: true, ..cand("chrome") }, 30), PlayingAudio);
    assert_eq!(v(Candidate { owns_clipboard: true, ..cand("WINWORD") }, 30), OwnsClipboard);
    assert_eq!(v(Candidate { cpu: 15.0, ..cand("Photoshop") }, 30), Busy);
    assert_eq!(v(Candidate { io: 5e6, ..cand("chrome") }, 30), Busy); // đang tải file
    assert_eq!(v(Candidate { ram: 10 << 20, ..cand("notepad") }, 30), TooSmall);
    assert_eq!(v(Candidate { has_window: false, ..cand("node") }, 30), NoWindow);
    assert_eq!((v(cand("explorer"), 30), v(cand("ManagerWindows.App"), 30)), (Protected, Protected));
    assert_eq!(hibernation::decide(&cand("EXCEL"), 1800, &o, true), AlreadyAsleep);
    let o = HibernationOptions { only_minimized: true, idle_minutes: 5, ..Default::default() };
    assert_eq!(hibernation::decide(&cand("EXCEL"), 360, &o, false), NotMinimized);
    assert_eq!(hibernation::decide(&Candidate { all_minimized: true, ..cand("EXCEL") }, 360, &o, false), Hibernate);
}

#[test]
fn process_tree_and_activity_tracker() {
    let parent = HashMap::from([(10, 1), (11, 10), (12, 10), (13, 12), (20, 1), (4, 0)]);
    let mut v: Vec<_> = hibernation::with_descendants(&[10], &parent).into_iter().collect();
    v.sort();
    assert_eq!(v, [10, 11, 12, 13]);
    let mut t = ActivityTracker::new(mins(-60));
    t.mark("chrome", t0());
    assert_eq!((t.last_active("CHROME"), t.last_active("EXCEL")), (t0(), mins(-60)));
}

#[test]
fn hibernation_defaults_upgrade_and_normalize() {
    let o = HibernationOptions::default();
    for n in ["Zalo", "olk", "UltraViewer_Desktop", "AnyDesk", "DeskIn", "tailscale-ipn", "wireguard", "UniKeyNT", "EVKey64"] {
        assert!(o.is_excluded(n), "{n}");
    }
    assert_eq!(CiSet::new(&o.excluded).len(), o.excluded.len());
    // Cấu hình cũ: người dùng đã bỏ Zalo, thêm app riêng.
    let mut o = HibernationOptions { excluded: s(&["Telegram", "myapp"]), defaults_version: 0, ..Default::default() };
    o.upgrade();
    assert!(!o.is_excluded("Zalo") && o.is_excluded("myapp") && o.is_excluded("tailscale-ipn") && o.is_excluded("UniKeyNT"));
    assert_eq!(o.defaults_version, CURRENT_DEFAULTS);
    o.excluded.retain(|n| n != "tailscale-ipn");
    o.upgrade();
    assert!(!o.is_excluded("tailscale-ipn"));
    let mut o = HibernationOptions { excluded: s(&["Zalo", "zalo.exe", " Chrome.EXE ", "", "chrome", "Telegram"]), defaults_version: CURRENT_DEFAULTS, ..Default::default() };
    o.upgrade();
    assert_eq!(o.excluded, ["Zalo", "Chrome", "Telegram"]);
    assert!(o.is_excluded("ZALO.exe") && !o.is_excluded("notepad"));
}
