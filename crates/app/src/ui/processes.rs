//! Tiến trình: app nào đang ngốn CPU/RAM/ổ, đóng, khởi động lại, trả RAM; hộp thoại tiến trình sót.
use super::*;
use crate::bridge::{Leftover, kill, service};
use crate::host::describe;
use crate::restarter;
use crate::texts::number;
use mw_core::hibernation;
use mw_core::i18n::age;
use mw_core::ipc::{TrimResult, cmd as ipc_cmd};
use mw_core::lag::{self, LagCause, LagResource};
use mw_core::leftovers::reason;
use mw_core::priority::is_protected;
use mw_core::processes::{AppGroup, ProcessKind, group, is_hot};
use mw_core::util::*;
use mw_win::{files, meters, process, sys};
use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Instant;

const TAB: usize = 7;
pub const SELF: &str = "ManagerWindows.App";

/// Bộ đo ở luồng nền, giữ mốc giữa các lần đo.
#[derive(Default)]
struct Meters {
    processes: process::Sampler,
    cpu: meters::CpuMeter,
    disk: Option<meters::DiskMeter>,
    hot: HashSet<String>,
}

#[derive(Clone)]
struct Row {
    g: AppGroup,
    title: String,
    /// Đang ngốn CPU hoặc bị nêu tên trong chẩn đoán lag: hiện cả khi là tiến trình hệ thống.
    hot: bool,
}

impl Row {
    fn can_act(&self) -> bool {
        !is_protected(&self.g.name) && !eq_ci(&self.g.name, SELF)
    }
    /// Windows Explorer được khởi động lại (sửa taskbar bị đơ) dù không cho đóng.
    fn can_restart(&self) -> bool {
        self.can_act() || eq_ci(&self.g.name, "explorer")
    }
}

struct Sample {
    rows: Vec<Row>,
    lag: Vec<LagCause>,
    cpu: f64,
    memory: sys::Memory,
    disk: meters::DiskSample,
}

fn sample(m: &Mutex<Meters>) -> Sample {
    let mut m = m.lock().unwrap();
    let groups = group(&m.processes.sample(), sys::session(), sys::windows_dir());
    let (cpu, memory, disk) = (m.cpu.sample(), sys::memory(), m.disk.get_or_insert_default().sample());
    let lag = lag::analyze(cpu, disk.busy, memory.used_percent(), &groups, disk.busiest.as_deref());
    let named: HashSet<String> = lag.iter().flat_map(|c| &c.top).map(|a| a.name.to_lowercase()).collect();
    let mut hot = HashSet::new();
    let row = |g: AppGroup| {
        let key = g.name.to_lowercase();
        // App được nêu tên trong chẩn đoán phải có trong bảng để kiểm tra hay đóng.
        let is = named.contains(&key) || is_hot(m.hot.contains(&key), g.cpu);
        if is {
            hot.insert(key);
        }
        Row { title: describe(&g.name, g.path.as_deref()), hot: is, g }
    };
    let rows = groups.into_iter().map(row).collect();
    m.hot = hot;
    Sample { rows, lag, cpu, memory, disk }
}

fn rate(bytes_per_sec: f64) -> String {
    if bytes_per_sec < 1024.0 { "0 KB/s".into() } else { format!("{}/s", format_bytes(bytes_per_sec as i64)) }
}

fn kind_text(k: ProcessKind) -> String {
    t(match k {
        ProcessKind::App => "Proc_Kind_App",
        ProcessKind::Background => "Proc_Kind_Background",
        ProcessKind::System => "Proc_Kind_System",
    })
}

fn lag_text(c: &LagCause) -> String {
    let app = |a: &AppGroup| {
        let value = match c.resource {
            LagResource::Disk => rate(a.io),
            LagResource::Cpu => format!("{:.0}% CPU", a.cpu),
            LagResource::Memory => format_bytes(a.ram),
        };
        format!("{} ({value})", describe(&a.name, a.path.as_deref()))
    };
    let apps = if c.top.is_empty() { t("Lag_NoApp") } else { c.top.iter().map(app).collect::<Vec<_>>().join(", ") };
    let text = f(&format!("Lag_{:?}", c.resource), &[("percent", &format!("{:.0}", c.percent)), ("disk", &c.detail.as_deref().unwrap_or("")), ("apps", &apps)]);
    if c.unattributed > 0.0 { format!("{text} {}", f("Lag_CpuUnattributed", &[("percent", &format!("{:.0}", c.unattributed))])) } else { text }
}

/// Dừng các tiến trình, trả (số xong, số lỗi).
fn stop(pids: &[u32]) -> (usize, usize) {
    let ok = pids.iter().filter(|p| kill(**p) || !process::is_alive(**p)).count();
    (ok, pids.len() - ok)
}

fn stopped_text(count: usize, failed: usize, ram: i64) -> String {
    f(if failed == 0 { "Left_Stopped" } else { "Left_StoppedPartial" }, &[("count", &count), ("failed", &failed), ("ram", &format_bytes(ram))])
}

fn app_list(v: &[Leftover]) -> String {
    v.iter().map(|g| format!("\n• {} ({})", describe(&g.name, g.path.as_deref()), g.pids.len())).collect()
}

fn leftovers() -> Vec<Leftover> {
    let v: Vec<Leftover> = bridge::ask(cmd::LEFTOVERS, ()).unwrap_or_default();
    v.iter().for_each(|g| _ = describe(&g.name, g.path.as_deref())); // đọc sẵn tên app ở luồng nền
    v
}

pub struct ProcessesTab {
    ctx: Rc<Ctx>,
    grid: Grid,
    meters: Arc<Mutex<Meters>>,
    rows: RefCell<Vec<Row>>,
    /// Tên app của từng dòng đang hiện.
    shown: RefCell<Vec<String>>,
    sampling: StdCell<bool>,
    closed_checked: StdCell<Option<Instant>>,
    left_grid: Grid,
    left: RefCell<Vec<(Leftover, bool)>>,
}

impl ProcessesTab {
    pub fn new(ctx: Rc<Ctx>) -> Rc<Self> {
        let columns = vec![
            flex("Col_App", 1.0).sort(),
            fixed("Col_Kind", 88.0).sort(),
            fixed("Col_Processes", 62.0).right().sort(),
            fixed("CPU", 90.0).sort(),
            fixed("RAM", 116.0).sort(),
            fixed("Proc_DiskColumn", 80.0).right().sort(),
            fixed("", 222.0),
        ];
        let left = vec![fixed("", 24.0), flex("Col_App", 1.0), fixed("Left_Reason", 200.0), fixed("Col_Processes", 74.0).right(), fixed("RAM", 80.0).right(), fixed("Left_Age", 90.0).right(), fixed("", 210.0)];
        let me = Rc::new(ProcessesTab {
            ctx,
            grid: Grid::new(columns, (3, true)),
            meters: Default::default(),
            rows: Default::default(),
            shown: Default::default(),
            sampling: Default::default(),
            closed_checked: Default::default(),
            left_grid: Grid::new(left, (9, false)),
            left: Default::default(),
        });
        me.labels();
        me.settings();
        let win = me.ctx.win();
        let g = win.global::<Proc>();
        let a = me.clone();
        g.on_filter(move || a.fill());
        let a = me.clone();
        g.on_sort(move |c| {
            // Cột số đo sắp từ lớn đến bé trước.
            let (by, _) = a.grid.order.get();
            a.grid.sort_by(c as usize);
            if by != c as usize && (3..=5).contains(&c) {
                a.grid.order.set((c as usize, true));
            }
            a.ctx.win().global::<Proc>().set_apps(a.grid.data());
            a.fill();
        });
        let a = me.clone();
        g.on_act(move |i, k| a.act(i as usize, k));
        let a = me.clone();
        g.on_free_memory(move || a.free_memory());
        let a = me.clone();
        g.on_leftovers(move || a.open_leftovers());
        let a = me.clone();
        g.on_stop_closed(move || a.stop_closed());
        let a = me.clone();
        g.on_save(move || a.save());

        let l = win.global::<Left>();
        let a = me.clone();
        l.on_scan(move || a.scan_left(None));
        let a = me.clone();
        l.on_toggle(move |i, on| {
            if let Some(x) = a.left.borrow_mut().get_mut(i as usize) {
                x.1 = on;
            }
            a.fill_left();
        });
        let a = me.clone();
        l.on_select_all(move || {
            a.left.borrow_mut().iter_mut().for_each(|x| x.1 = true);
            a.fill_left();
        });
        let a = me.clone();
        l.on_stop_selected(move || {
            let v = a.left.borrow().iter().filter(|x| x.1).map(|x| x.0.clone()).collect();
            a.stop_left(v);
        });
        let a = me.clone();
        l.on_act(move |i, k| a.act_left(i as usize, k));
        let a = me.clone();
        l.on_closed(move || {
            a.closed_checked.set(None);
            a.tick();
        });
        me
    }

    fn labels(&self) {
        let win = self.ctx.win();
        let g = win.global::<Proc>();
        g.set_apps(self.grid.data());
        g.set_kinds(strings(["Proc_FilterUserApps", "Proc_Kind_App", "Proc_Kind_Background", "Proc_KindAll"].map(t)));
        win.global::<Left>().set_apps(self.left_grid.data());
        self.fill();
        self.fill_left();
    }

    fn settings(&self) {
        let c = self.ctx.host.config();
        let win = self.ctx.win();
        let g = win.global::<Proc>();
        g.set_alerts(c.monitor.alerts_enabled);
        g.set_alert_cpu(c.monitor.cpu_percent.to_string().into());
        g.set_alert_ram(c.monitor.ram_mb.to_string().into());
        g.set_alert_seconds(c.monitor.sustain_seconds.to_string().into());
        g.set_ignored(c.monitor.ignored.join("\n").into());
        g.set_stop_idle(c.leftovers.auto_stop_idle);
        g.set_stop_closed_apps(c.leftovers.auto_stop_closed);
    }

    fn save(&self) {
        let win = self.ctx.win();
        let g = win.global::<Proc>();
        let int = |s: SharedString, low: i32, high: i32, old: i32| s.trim().parse::<i32>().map_or(old, |v| v.clamp(low, high));
        let names = g.get_ignored().split([',', '\n']).map(|n| strip_exe(n.trim()).to_string()).filter(|n| !n.is_empty()).collect();
        self.ctx.save(|c| {
            let m = &mut c.monitor;
            m.alerts_enabled = g.get_alerts();
            m.cpu_percent = int(g.get_alert_cpu(), 1, 100, m.cpu_percent);
            m.ram_mb = int(g.get_alert_ram(), 100, i32::MAX, m.ram_mb);
            m.sustain_seconds = int(g.get_alert_seconds(), 10, 3600, m.sustain_seconds);
            m.ignored = names;
            c.leftovers.auto_stop_idle = g.get_stop_idle();
            c.leftovers.auto_stop_closed = g.get_stop_closed_apps();
        });
        self.settings();
        self.ctx.status(TAB, t(if g.get_stop_idle() || g.get_stop_closed_apps() { "Left_AutoStopOn" } else { "Saved" }));
    }

    fn show_sample(&self, s: Sample) {
        let win = self.ctx.win();
        let g = win.global::<Proc>();
        g.set_cpu(s.cpu as f32 / 100.0);
        g.set_ram(s.memory.used_percent() as f32 / 100.0);
        g.set_ram_text(f("Proc_RamUsed", &[("used", &format_bytes(s.memory.total - s.memory.free)), ("total", &format_bytes(s.memory.total))]).into());
        g.set_disk(s.disk.busy as f32 / 100.0);
        g.set_disk_text(f("Proc_DiskDetail", &[("disk", &s.disk.busiest.as_deref().unwrap_or("–")), ("speed", &rate(s.disk.bytes_per_sec))]).into());
        g.set_count(number(s.rows.iter().map(|r| r.g.pids.len() as i64).sum()).into());
        g.set_background(number(s.rows.iter().filter(|r| r.g.kind == ProcessKind::Background).count() as i64).into());
        let note = |c: &LagCause| Note { icon: icons::WARNING.into(), tone: if c.percent >= 95.0 { tone::CRITICAL } else { tone::WARN }, text: lag_text(c).into(), ..Default::default() };
        g.set_lag(list(s.lag.iter().map(note).collect()));
        *self.rows.borrow_mut() = s.rows;
        self.fill();
    }

    fn fill(&self) {
        let win = self.ctx.win();
        let g = win.global::<Proc>();
        let (kind, search) = (g.get_kind(), g.get_search().trim().to_lowercase());
        let rows = self.rows.borrow();
        let wanted = |r: &&Row| {
            let kind_ok = match kind {
                1 => r.g.kind == ProcessKind::App,
                2 => r.g.kind == ProcessKind::Background,
                3 => true,
                _ => r.g.kind != ProcessKind::System || r.hot,
            };
            kind_ok && (search.is_empty() || r.title.to_lowercase().contains(&search) || r.g.name.to_lowercase().contains(&search))
        };
        let mut v: Vec<&Row> = rows.iter().filter(wanted).collect();
        let (by, desc) = self.grid.order.get();
        let cpu = |r: &Row| (r.g.cpu * 10.0).round();
        v.sort_by(|a, b| {
            let o = match by {
                0 => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
                1 => (a.g.kind as i32).cmp(&(b.g.kind as i32)),
                2 => a.g.pids.len().cmp(&b.g.pids.len()),
                4 => a.g.ram.cmp(&b.g.ram),
                5 => a.g.io.total_cmp(&b.g.io),
                _ => cpu(a).total_cmp(&cpu(b)),
            };
            (if desc { o.reverse() } else { o }).then_with(|| b.g.ram.cmp(&a.g.ram))
        });
        let max = |f: fn(&Row) -> f64| rows.iter().map(f).fold(1.0, f64::max);
        let (max_cpu, max_ram) = (max(|r| r.g.cpu), max(|r| r.g.ram as f64));
        let line = |r: &&Row| -> Line {
            let on = |yes: bool, key: &str| if yes { t(key) } else { String::new() };
            let cpu = if r.g.cpu < 0.1 { "0%".into() } else { format!("{}%", trim_num(r.g.cpu, 1)) };
            let act = r.can_act();
            vec![
                txt(r.title.as_str()).tip(format!("{} · {}", r.g.name, r.g.path.as_deref().unwrap_or(""))),
                badge(kind_text(r.g.kind), tone::NORMAL, ""),
                num(r.g.pids.len().to_string()),
                share(r.g.cpu / max_cpu, cpu),
                share(r.g.ram as f64 / max_ram, format_bytes(r.g.ram)),
                num(rate(r.g.io)),
                Cell { on: true, ..links(&[&on(r.can_restart(), "Proc_Restart"), &on(act, "Proc_Trim"), &on(act, "Proc_EndTask")]) },
            ]
            .into()
        };
        self.grid.set(v.iter().map(line).collect());
        *self.shown.borrow_mut() = v.iter().map(|r| r.g.name.clone()).collect();
    }

    fn row(&self, i: usize) -> Option<Row> {
        let name = self.shown.borrow().get(i).cloned()?;
        self.rows.borrow().iter().find(|r| r.g.name == name).cloned()
    }

    fn act(self: &Rc<Self>, i: usize, action: i32) {
        let Some(r) = self.row(i) else { return };
        let app = r.title.clone();
        let (name, pids) = (r.g.name.clone(), r.g.pids.clone());
        match action {
            0 if r.can_restart() && !self.ctx.busy(TAB) => {
                if !self.ctx.confirm(&f("Restart_Confirm", &[("app", &app)])) {
                    return;
                }
                let working = f("Restart_Working", &[("app", &app)]);
                self.run(move |_| restarter::restart(&name, &pids), move |r| match r {
                    Ok(n) => f(if n > 0 { "Restart_DoneForced" } else { "Restart_Done" }, &[("app", &app), ("count", &n)]),
                    Err(e) => f("Restart_Failed", &[("app", &app), ("error", &e)]),
                });
                self.ctx.status(TAB, working);
            }
            1 if r.can_act() => {
                let before = r.g.ram;
                let job = move |_: &Host| {
                    let failed = pids.iter().filter(|p| !process::trim(**p)).count();
                    std::thread::sleep(Duration::from_millis(500));
                    let after: i64 = process::snapshot().iter().filter(|p| pids.contains(&p.pid)).map(|p| p.ram).sum();
                    (failed, (before - after).max(0))
                };
                self.run(job, move |(failed, freed)| f(if failed == 0 { "Proc_TrimmedApp" } else { "Proc_TrimmedAppPartial" }, &[("app", &app), ("size", &format_bytes(freed)), ("failed", &failed)]));
            }
            2 if !r.can_act() => self.ctx.status(TAB, f("Proc_Protected", &[("app", &app)])),
            2 if !self.ctx.busy(TAB) => {
                if !self.ctx.confirm(&f("Proc_ConfirmEnd", &[("app", &app), ("count", &pids.len())])) {
                    return;
                }
                self.run(move |_| stop(&pids), move |(ok, failed)| {
                    log::info("processes", format!("đóng {name}: {ok} xong, {failed} lỗi"));
                    f(if failed == 0 { "Proc_Ended" } else { "Proc_EndPartial" }, &[("app", &app), ("count", &ok), ("failed", &failed)])
                });
            }
            3 => _ = r.g.path.as_deref().inspect(|p| _ = files::reveal(p)),
            4 => {
                self.ctx.save(|c| {
                    if !contains_ci(&c.monitor.ignored, &name) {
                        c.monitor.ignored.push(name.clone());
                    }
                });
                self.settings();
                self.ctx.status(TAB, f("Proc_Ignored", &[("app", &app)]));
            }
            5 => {
                let key = if !r.can_act() {
                    "Proc_CannotNeverHibernate"
                } else if self.ctx.host.config().hibernation.is_excluded(&name) {
                    "Hib_AlreadyExcluded"
                } else {
                    self.ctx.save(|c| c.hibernation.excluded.push(hibernation::normalize_name(&name).into()));
                    work(move || bridge::tell(cmd::WAKE, name), |_| {});
                    "Hib_Excluded"
                };
                self.ctx.status(TAB, f(key, &[("app", &app)]));
            }
            _ => {}
        }
    }

    /// Chạy việc rồi đo lại ngay để bảng khớp với kết quả.
    fn run<T: Send + 'static>(self: &Rc<Self>, job: impl FnOnce(&Host) -> T + Send + 'static, done: impl FnOnce(T) -> String + 'static) {
        let me = self.clone();
        self.ctx.run(TAB, job, move |r| {
            let s = done(r);
            me.tick();
            s
        });
    }

    /// Trả RAM toàn máy: mọi app trong phiên (dịch vụ nền làm được cả app chạy quyền admin) và xả bộ nhớ đệm.
    fn free_memory(self: &Rc<Self>) {
        let job = |_: &Host| {
            let before = sys::memory().free;
            let r = service::<TrimResult>(ipc_cmd::TRIM_MEMORY, ());
            if r.is_err() {
                process::trim_all(|p| p.session == sys::session() && !is_protected(&p.name));
            }
            std::thread::sleep(Duration::from_secs(1));
            (before, sys::memory().free, r.is_ok_and(|r| r.standby_purged))
        };
        self.run(job, |(before, after, purged)| {
            let text = f("Proc_Freed", &[("size", &format_bytes((after - before).max(0))), ("before", &format_bytes(before)), ("after", &format_bytes(after))]);
            format!("{text} {}", t(if purged { "Proc_StandbyPurged" } else { "Proc_StandbySkipped" }))
        });
    }

    // ---------- App đã đóng cửa sổ mà vẫn chạy ----------

    /// Mỗi 30 giây khi đang xem tab.
    fn check_closed(self: &Rc<Self>) {
        if self.closed_checked.get().is_some_and(|t| t.elapsed().as_secs() < 30) {
            return;
        }
        self.closed_checked.set(Some(Instant::now()));
        let me = self.clone();
        work(leftovers, move |v| {
            let v: Vec<Leftover> = v.into_iter().filter(|g| g.reasons & reason::WINDOW_CLOSED != 0).collect();
            let apps = v.iter().take(4).map(|g| format!("{} ({})", describe(&g.name, g.path.as_deref()), g.pids.len())).collect::<Vec<_>>().join(", ");
            let text = if v.is_empty() { String::new() } else { f("Proc_ClosedApps", &[("apps", &apps), ("ram", &format_bytes(v.iter().map(|g| g.ram).sum()))]) };
            me.ctx.win().global::<Proc>().set_closed(text.into());
        });
    }

    fn stop_closed(self: &Rc<Self>) {
        if self.ctx.busy(TAB) {
            return;
        }
        let me = self.clone();
        work(leftovers, move |v| {
            let v: Vec<Leftover> = v.into_iter().filter(|g| g.reasons & reason::WINDOW_CLOSED != 0).collect();
            if v.is_empty() {
                me.closed_checked.set(None);
                return me.ctx.status(TAB, t("Left_NoneFound"));
            }
            if !me.ctx.confirm(&f("Left_ConfirmStop", &[("apps", &app_list(&v))])) {
                return;
            }
            let (pids, ram): (Vec<u32>, i64) = (v.iter().flat_map(|g| g.pids.clone()).collect(), v.iter().map(|g| g.ram).sum());
            let a = me.clone();
            me.run(move |_| stop(&pids), move |(ok, failed)| {
                a.closed_checked.set(None);
                stopped_text(ok, failed, ram)
            });
        });
    }

    // ---------- Hộp thoại tiến trình sót ----------

    pub fn open_leftovers(self: &Rc<Self>) {
        self.ctx.win().global::<Left>().set_open(true);
        self.scan_left(None);
    }

    fn left_state(&self, busy: bool, status: String) {
        self.ctx.win().global::<Left>().set_state(TabState { busy, status: status.into() });
    }

    /// `after`: câu báo kết quả việc vừa làm, giữ lại sau khi quét.
    fn scan_left(self: &Rc<Self>, after: Option<String>) {
        self.left_state(true, t("Busy"));
        let me = self.clone();
        work(leftovers, move |v| {
            let found = f("Left_Found", &[("count", &v.len()), ("ram", &format_bytes(v.iter().map(|g| g.ram).sum()))]);
            let status = after.unwrap_or(if v.is_empty() { String::new() } else { found });
            *me.left.borrow_mut() = v.into_iter().map(|g| (g, false)).collect();
            me.fill_left();
            me.left_state(false, status);
        });
    }

    fn fill_left(&self) {
        let v = self.left.borrow();
        let line = |(g, on): &(Leftover, bool)| -> Line {
            let has = |r: u8| g.reasons & r != 0;
            let why = match () {
                _ if has(reason::NOT_RESPONDING) => badge(t("Left_Reason_Hung"), tone::CRITICAL, icons::ERROR_CIRCLE),
                _ if has(reason::WINDOW_CLOSED) => badge(t("Left_Reason_Closed"), tone::WARN, icons::DISMISS).tip(t("Left_Reason_ClosedTip")),
                _ if has(reason::ORPHAN) => badge(t("Left_Reason_Orphan"), tone::WARN, icons::WARNING),
                _ => badge(t("Left_Reason_Idle"), tone::NORMAL, icons::CLOCK),
            };
            let pids = g.pids.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(", ");
            let old = g.oldest.map_or("?".into(), |s| age((now() - s).num_seconds() as f64));
            vec![check(*on), txt(describe(&g.name, g.path.as_deref())).tip(format!("{} · {pids}", g.name)), why, num(g.pids.len().to_string()), num(format_bytes(g.ram)), num(old), links(&[&t("Left_Stop"), &t("Left_Ignore"), &t("Sug_OpenFolder")])].into()
        };
        self.left_grid.set(v.iter().map(line).collect());
        let picked: Vec<&Leftover> = v.iter().filter(|x| x.1).map(|x| &x.0).collect();
        let summary = f("Left_Selected", &[("count", &picked.len()), ("procs", &picked.iter().map(|g| g.pids.len()).sum::<usize>()), ("ram", &format_bytes(picked.iter().map(|g| g.ram).sum()))]);
        let win = self.ctx.win();
        let l = win.global::<Left>();
        l.set_empty(v.is_empty());
        l.set_summary(summary.into());
    }

    fn stop_left(self: &Rc<Self>, v: Vec<Leftover>) {
        if v.is_empty() || !self.ctx.confirm(&f("Left_ConfirmStop", &[("apps", &app_list(&v))])) {
            return;
        }
        self.left_state(true, t("Busy"));
        let (pids, ram): (Vec<u32>, i64) = (v.iter().flat_map(|g| g.pids.clone()).collect(), v.iter().map(|g| g.ram).sum());
        let me = self.clone();
        work(move || stop(&pids), move |(ok, failed)| {
            log::info("leftovers", format!("dừng {ok} tiến trình, {failed} lỗi"));
            me.scan_left(Some(stopped_text(ok, failed, ram)));
        });
    }

    fn act_left(self: &Rc<Self>, i: usize, action: i32) {
        let Some(g) = self.left.borrow().get(i).map(|x| x.0.clone()) else { return };
        match action {
            0 => self.stop_left(vec![g]),
            1 => {
                self.ctx.save(|c| {
                    if !contains_ci(&c.leftovers.ignored, &g.name) {
                        c.leftovers.ignored.push(g.name.clone());
                    }
                });
                self.left.borrow_mut().remove(i);
                self.fill_left();
                self.left_state(false, f("Left_Ignored", &[("app", &describe(&g.name, g.path.as_deref()))]));
            }
            _ => _ = g.path.as_deref().inspect(|p| _ = files::reveal(p)),
        }
    }
}

impl Page for Rc<ProcessesTab> {
    fn show(&self) {
        self.closed_checked.set(None);
        self.tick();
    }

    fn tick(&self) {
        self.check_closed();
        if self.sampling.replace(true) {
            return;
        }
        let (m, me) = (self.meters.clone(), self.clone());
        work(move || sample(&m), move |s| {
            me.sampling.set(false);
            me.show_sample(s);
        });
    }

    fn relabel(&self) {
        self.labels();
    }
}
