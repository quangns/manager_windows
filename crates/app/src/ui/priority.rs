//! Ưu tiên CPU: chọn app được ưu tiên hoặc hạ, xem app đang được điều phối, phân tích file Excel nặng.
use super::*;
use crate::bridge::{Status, ask};
use crate::host::describe;
use crate::texts::number;
use mw_core::excel::{self, ExcelEnvironment, ExcelReport, Severity};
use mw_core::priority::{AppChoice, is_protected};
use mw_core::util::*;
use mw_win::{files, process, reg, sys};
use std::cmp::Ordering;
use std::collections::BTreeMap;

const TAB: usize = 10;
const BIG_MEMORY: i64 = 150 << 20;
const CHOICES: [(AppChoice, &str); 3] = [(AppChoice::Normal, "Choice_Normal"), (AppChoice::Priority, "Choice_Priority"), (AppChoice::Background, "Choice_Background")];

#[derive(Clone, Default)]
struct RunningApp {
    name: String,
    title: String,
    processes: usize,
    ram: i64,
    window: bool,
}

pub struct PriorityTab {
    ctx: Rc<Ctx>,
    grid: Grid,
    managed: Grid,
    apps: RefCell<Vec<RunningApp>>,
    /// Thứ tự đang hiện: chỉ số trong `apps`.
    shown: RefCell<Vec<usize>>,
    status: RefCell<Status>,
    report: RefCell<Option<ExcelReport>>,
}

/// App của phiên đăng nhập này có cửa sổ, hoặc chạy nền ngoài thư mục Windows mà dùng nhiều RAM (OneDrive, Teams…).
fn running() -> Vec<RunningApp> {
    let windows = desktop::pids_with_windows();
    let mut groups = BTreeMap::<String, (RunningApp, u32)>::new();
    for p in process::snapshot().into_iter().filter(|p| p.pid > 4 && p.session == sys::session() && !is_protected(&p.name)) {
        let (g, _) = groups.entry(p.name.to_lowercase()).or_insert_with(|| (RunningApp { name: p.name.clone(), ..Default::default() }, p.pid));
        g.processes += 1;
        g.ram += p.ram;
        g.window |= windows.contains(&p.pid);
    }
    let named = |(mut g, pid): (RunningApp, u32)| {
        let path = process::path(pid);
        let system = path.as_deref().is_some_and(|p| is_under(p, sys::windows_dir()));
        g.title = describe(&g.name, path.as_deref());
        (g.window || (!system && g.ram >= BIG_MEMORY)).then_some(g)
    };
    let mut v: Vec<RunningApp> = groups.into_values().filter_map(named).collect();
    v.sort_by_key(|a| (!a.window, -a.ram));
    v
}

impl PriorityTab {
    pub fn new(ctx: Rc<Ctx>) -> Rc<Self> {
        let me = Rc::new(PriorityTab {
            ctx,
            grid: Grid::new(vec![flex("Col_App", 1.0).sort(), fixed("Hib_ProcessName", 150.0), fixed("Col_Processes", 90.0).right().sort(), fixed("RAM", 110.0).right().sort(), fixed("Col_Choice", 150.0).sort()], (9, false)),
            managed: Grid::new(vec![flex("Col_App", 1.0), fixed("Col_Processes", 100.0).right(), fixed("Col_Original", 140.0), fixed("Col_Applied", 140.0), fixed("Col_Reason", 160.0)], (9, false)),
            apps: Default::default(),
            shown: Default::default(),
            status: Default::default(),
            report: Default::default(),
        });
        let win = me.ctx.win();
        let g = win.global::<Prio>();
        let c = me.ctx.host.config();
        g.set_enabled(c.priority.enabled);
        g.set_top(c.priority.top_used_count.to_string().into());
        g.set_allow_high(c.priority.allow_high);
        g.set_excel(c.excel.enabled);
        g.set_heavy(c.excel.heavy_file_mb.to_string().into());
        me.labels();
        let a = me.clone();
        g.on_save(move || a.save());
        let a = me.clone();
        g.on_refresh(move || a.show());
        let a = me.clone();
        g.on_refilter(move || a.fill());
        let a = me.clone();
        g.on_sort(move |c| {
            a.grid.sort_by(c as usize);
            a.ctx.win().global::<Prio>().set_apps(a.grid.data());
            a.fill();
        });
        let a = me.clone();
        g.on_choose(move |row, k| {
            let app = a.shown.borrow().get(row as usize).and_then(|i| a.apps.borrow().get(*i).cloned());
            if let Some(app) = app {
                a.choose(&app, k as usize);
            }
        });
        let a = me.clone();
        g.on_add(move || a.add());
        let a = me.clone();
        g.on_pick(move || {
            if let Some(p) = a.ctx.dialog(|h| files::pick_file(h, &[("Excel", "*.xlsx;*.xlsm;*.xlsb;*.xls")])) {
                a.analyze(p);
            }
        });
        me
    }

    fn labels(&self) {
        let win = self.ctx.win();
        let g = win.global::<Prio>();
        g.set_choices(strings(CHOICES.map(|c| t(c.1))));
        g.set_apps(self.grid.data());
        g.set_managed(self.managed.data());
        self.fill();
        self.fill_live();
        self.fill_report();
    }

    fn fill(&self) {
        let c = self.ctx.host.config();
        let win = self.ctx.win();
        let g = win.global::<Prio>();
        let (filter, only_running) = (g.get_filter().trim().to_lowercase(), g.get_only_running());
        let apps = self.apps.borrow();
        let index = |a: &RunningApp| CHOICES.iter().position(|x| x.0 == c.priority.choice(&a.name)).unwrap_or(0);
        let mut v: Vec<usize> = (0..apps.len())
            .filter(|i| !only_running || apps[*i].processes > 0)
            .filter(|i| filter.is_empty() || apps[*i].title.to_lowercase().contains(&filter) || apps[*i].name.to_lowercase().contains(&filter))
            .collect();
        let (by, desc) = self.grid.order.get();
        v.sort_by(|x, y| {
            let (x, y) = (&apps[*x], &apps[*y]);
            let o = match by {
                0 => x.title.to_lowercase().cmp(&y.title.to_lowercase()),
                2 => x.processes.cmp(&y.processes),
                3 => x.ram.cmp(&y.ram),
                4 => index(x).cmp(&index(y)),
                _ => Ordering::Equal,
            };
            if desc { o.reverse() } else { o }
        });
        let line = |i: &usize| -> Line {
            let a = &apps[*i];
            let on = a.processes > 0;
            vec![
                txt(a.title.as_str()).tip(a.title.as_str()),
                num(a.name.as_str()).tone(tone::MUTED),
                num(if on { a.processes.to_string() } else { String::new() }),
                if on { num(format_bytes(a.ram)) } else { txt(t("Prio_NotRunning")).tone(tone::MUTED) },
                choice(index(a)),
            ]
            .into()
        };
        self.grid.set(v.iter().map(line).collect());
        g.set_app_count(v.len() as i32);
        *self.shown.borrow_mut() = v;
        let names = |v: &[String]| if v.is_empty() { "—".to_string() } else { v.join(", ") };
        g.set_summary(f("Prio_ChosenSummary", &[("priority", &names(&c.priority.pinned)), ("background", &names(&c.priority.background))]).into());
    }

    fn fill_live(&self) {
        let s = self.status.borrow();
        let win = self.ctx.win();
        let g = win.global::<Prio>();
        // Gộp theo app: Chrome có thể vài chục tiến trình con, hiện một dòng.
        let mut groups = BTreeMap::<String, Vec<&bridge::Managed>>::new();
        for m in &s.managed {
            groups.entry(m.name.to_lowercase()).or_default().push(m);
        }
        let line = |v: Vec<&bridge::Managed>| -> Line {
            let mut reasons: Vec<String> = vec![];
            for r in v.iter().filter(|m| !m.reason.is_empty()).map(|m| t(&format!("Reason_{}", m.reason))) {
                if !reasons.contains(&r) {
                    reasons.push(r);
                }
            }
            let applied = v.iter().map(|m| m.applied).max().unwrap_or(v[0].applied);
            let level = |l| t(&format!("Level_{l:?}"));
            let reasons = reasons.join(", ");
            vec![txt(v[0].name.as_str()), num(v.len().to_string()), txt(level(v[0].original)), txt(level(applied)), txt(reasons.as_str()).tip(reasons)].into()
        };
        g.set_managed_count(groups.len() as i32);
        self.managed.set(groups.into_values().map(line).collect());
        let x = &s.excel;
        g.set_excel_status(
            if x.running {
                let file = x.file.as_deref().unwrap_or("?");
                f(if x.heavy { "Excel_Heavy" } else { "Excel_Normal" }, &[("file", &file), ("ram", &format_bytes(x.ram)), ("cpu", &format!("{:.0}", x.cpu))])
            } else {
                t("Excel_NotRunning")
            }
            .into(),
        );
    }

    fn fill_report(&self) {
        let report = self.report.borrow();
        let Some(r) = report.as_ref() else { return };
        let win = self.ctx.win();
        let g = win.global::<Prio>();
        g.set_report(file_name(&r.path).into());
        let size = format_bytes(r.file_bytes);
        let summary = if r.parsed {
            let (cells, formulas) = (r.sheets.iter().map(|s| s.cells).sum(), r.sheets.iter().map(|s| s.formulas).sum());
            f("Excel_Summary", &[("size", &size), ("sheets", &r.sheets.len()), ("cells", &number(cells)), ("formulas", &number(formulas)), ("styles", &number(r.cell_styles)), ("media", &format_bytes(r.media_bytes))])
        } else {
            f("Excel_SummaryBinary", &[("size", &size)])
        };
        g.set_report_summary(summary.into());
        let mut v: Vec<_> = r.suggestions.iter().collect();
        v.sort_by_key(|s| std::cmp::Reverse(s.severity as i32));
        let advice = |s: &excel::ExcelSuggestion| {
            let args: Vec<(&str, &dyn std::fmt::Display)> = s.args.iter().map(|(k, v)| (*k, v as &dyn std::fmt::Display)).collect();
            let tone = match s.severity {
                Severity::Critical => tone::CRITICAL,
                Severity::Warning => tone::WARN,
                Severity::Info => tone::ACCENT,
            };
            Advice { level: t(&format!("Severity_{:?}", s.severity)).into(), tone, text: f(&format!("ExcelS_{}", s.code), &args).into() }
        };
        g.set_advice(list(v.into_iter().map(advice).collect()));
    }

    fn choose(&self, app: &RunningApp, k: usize) {
        let (choice, label) = CHOICES[k.min(2)];
        self.ctx.save(|c| c.priority.set_choice(&app.name, choice));
        self.fill();
        self.ctx.status(TAB, f("Prio_ChoiceSaved", &[("app", &app.title), ("choice", &t(label))]));
    }

    /// Ưu tiên một app theo tên tiến trình, kể cả khi app chưa mở (vd. EXCEL).
    fn add(&self) {
        let win = self.ctx.win();
        let g = win.global::<Prio>();
        let text = g.get_name();
        let name = strip_exe(text.trim());
        if name.is_empty() {
            return;
        }
        if is_protected(name) {
            return self.ctx.status(TAB, f("Usage_PinProtected", &[("name", &name)]));
        }
        let known = self.apps.borrow().iter().find(|a| eq_ci(&a.name, name)).cloned();
        let app = known.unwrap_or_else(|| {
            let new = RunningApp { name: name.into(), title: name.into(), ..Default::default() };
            self.apps.borrow_mut().push(new.clone());
            new
        });
        g.set_name("".into());
        self.choose(&app, 1);
    }

    /// Phân tích file và hiện gợi ý (gọi cả khi bấm vào thông báo Excel nặng).
    pub fn analyze(self: &Rc<Self>, path: String) {
        let me = self.clone();
        let job = move |_: &Host| {
            let m = sys::memory();
            let env = ExcelEnvironment { office_64bit: reg::office_64bit(), free_memory_percent: Some(100.0 - m.used_percent()) };
            excel::analyze(&path, &env, &Cancel::default())
        };
        self.ctx.run(TAB, job, move |r| match r {
            Ok(r) => {
                *me.report.borrow_mut() = Some(r);
                me.fill_report();
                String::new()
            }
            Err(e) => error_text(e),
        });
    }

    fn save(&self) {
        let win = self.ctx.win();
        let g = win.global::<Prio>();
        let old = self.ctx.host.config();
        let number = |s: SharedString, old: i32, low: i32, high: i32| s.trim().parse::<i32>().map_or(old, |v| v.clamp(low, high));
        let top = number(g.get_top(), old.priority.top_used_count, 0, 10);
        let heavy = number(g.get_heavy(), old.excel.heavy_file_mb, 1, 100_000);
        self.ctx.save(|c| {
            (c.priority.enabled, c.priority.top_used_count, c.priority.allow_high) = (g.get_enabled(), top, g.get_allow_high());
            (c.excel.enabled, c.excel.heavy_file_mb) = (g.get_excel(), heavy);
        });
        g.set_top(top.to_string().into());
        g.set_heavy(heavy.to_string().into());
        self.ctx.status(TAB, t("Saved"));
    }
}

impl Page for Rc<PriorityTab> {
    fn show(&self) {
        let me = self.clone();
        work(running, move |mut v| {
            // App đã chọn nhưng đang không chạy vẫn hiện để bỏ chọn được (ẩn khi bật "Chỉ app đang chạy").
            let c = me.ctx.host.config();
            for n in c.priority.pinned.iter().chain(&c.priority.background) {
                if !v.iter().any(|a| eq_ci(&a.name, n)) {
                    v.push(RunningApp { name: n.clone(), title: n.clone(), ..Default::default() });
                }
            }
            *me.apps.borrow_mut() = v;
            me.fill();
        });
        self.tick();
    }

    fn tick(&self) {
        let me = self.clone();
        work(|| ask::<Status>(cmd::STATUS, ()).unwrap_or_default(), move |s| {
            *me.status.borrow_mut() = s;
            me.fill_live();
        });
    }

    fn relabel(&self) {
        self.labels();
    }
}
