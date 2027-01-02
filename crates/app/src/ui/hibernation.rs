//! Ngủ đông: tạm dừng app lâu không dùng, danh sách không bao giờ ngủ, ngủ đông tab trình duyệt.
use super::*;
use crate::bridge::{SleepCandidate, Sleeping, Status, ask, tell};
use crate::host::describe;
use crate::elevate::Failure;
use crate::tabsleep;
use mw_core::hibernation::{Verdict, normalize_name};
use mw_core::i18n::duration;
use mw_core::priority::is_protected;
use mw_core::tab_sleep::{Browser, Savings, TabSleepRequest, parse_exceptions};
use mw_core::util::*;
use mw_win::{policies, process};
use std::collections::HashMap;

const TAB: usize = 9;
const LEVELS: [&str; 3] = ["TabSleep_Moderate", "TabSleep_Balanced", "TabSleep_Maximum"];

pub struct HibernationTab {
    ctx: Rc<Ctx>,
    excluded: Grid,
    sleeping: Grid,
    watch: Grid,
    browsers: Rc<VecModel<BrowserRow>>,
    data: RefCell<Data>,
    reading: StdCell<bool>,
    /// App vừa thêm (mới nhất trước), nằm trên đầu danh sách với nhãn "Mới thêm" tới khi mở lại tab.
    added: RefCell<Vec<String>>,
    selected: RefCell<String>,
    /// Tên hiển thị của app vừa chọn bằng tâm ngắm (để thông báo đẹp hơn khi bấm Thêm).
    picked: RefCell<Option<(String, String)>>,
}

#[derive(Default)]
struct Data {
    asleep: Vec<Sleeping>,
    watch: Vec<SleepCandidate>,
    /// Đường dẫn và RAM của app đang chạy, theo tên viết thường.
    paths: HashMap<String, String>,
    excluded: Vec<String>,
}

struct Read {
    status: Status,
    ram: HashMap<String, i64>,
}

/// App có đưa vào danh sách "không bao giờ ngủ" được không.
fn can_exclude(name: &str) -> bool {
    !name.is_empty() && !is_protected(name) && !eq_ci(name, processes::SELF)
}

/// App của cửa sổ: (tên tiến trình, tên hiển thị).
pub fn app_of(h: HWND) -> Option<(String, String)> {
    let pid = desktop::app_pid_of(h);
    let name = process::find(pid)?.name;
    let title = describe(&name, process::path(pid).as_deref());
    Some((name, title))
}

impl HibernationTab {
    pub fn new(ctx: Rc<Ctx>) -> Rc<Self> {
        let me = Rc::new(HibernationTab {
            ctx,
            excluded: Grid::new(vec![flex("Col_App", 1.0), fixed("", 130.0), fixed("Hib_ProcessName", 220.0), fixed("", 90.0).right()], (9, false)),
            sleeping: Grid::new(vec![flex("Col_App", 1.0), fixed("Hib_Since", 90.0).right(), fixed("Hib_RamFreed", 140.0).right(), fixed("Col_Processes", 100.0).right(), fixed("", 100.0).right()], (9, false)),
            watch: Grid::new(vec![flex("Col_App", 1.0), fixed("Hib_IdleFor", 130.0).right(), fixed("Col_Status", 260.0), fixed("", 200.0)], (9, false)),
            browsers: Default::default(),
            data: Default::default(),
            reading: Default::default(),
            added: Default::default(),
            selected: Default::default(),
            picked: Default::default(),
        });
        let win = me.ctx.win();
        let g = win.global::<Hib>();
        let c = me.ctx.host.config();
        g.set_enabled(c.hibernation.enabled);
        g.set_idle(c.hibernation.idle_minutes.to_string().into());
        g.set_only_minimized(c.hibernation.only_minimized);
        g.set_min_ram(c.hibernation.min_ram_mb.to_string().into());
        g.set_tabs_enabled(c.tab_sleep.enabled);
        g.set_tabs_level(c.tab_sleep.savings as i32);
        g.set_tabs_exceptions(c.tab_sleep.exceptions.join("\n").into());
        let row = |b: &Browser| BrowserRow { name: b.info().name.into(), on: c.tab_sleep.browsers.contains(b), installed: policies::is_installed(*b), ..Default::default() };
        me.browsers.extend(Browser::ALL.iter().map(row));
        g.set_browsers(me.browsers.clone().into());
        me.labels();

        let a = me.clone();
        g.on_save(move || a.save());
        let a = me.clone();
        g.on_wake_all(move || {
            let me = a.clone();
            work(|| tell(cmd::WAKE, ""), move |_| {
                me.ctx.status(TAB, t("Hib_WokenAll"));
                me.read();
            });
        });
        let a = me.clone();
        g.on_wake(move |i| {
            let Some(name) = a.data.borrow().asleep.get(i as usize).map(|s| s.name.clone()) else { return };
            let me = a.clone();
            let app = a.title(&name);
            work(move || tell(cmd::WAKE, name), move |_| {
                me.ctx.status(TAB, f("Hib_Woken", &[("app", &app)]));
                me.read();
            });
        });
        let rows = me.browsers.clone();
        g.on_browser(move |i, on| {
            if let Some(b) = rows.row_data(i as usize) {
                rows.set_row_data(i as usize, BrowserRow { on, ..b });
            }
        });
        let a = me.clone();
        g.on_pick(move || a.pick());
        let a = me.clone();
        g.on_add(move || a.add_by_name());
        let a = me.clone();
        g.on_remove(move |i| {
            let Some(name) = a.data.borrow().excluded.get(i as usize).cloned() else { return };
            a.ctx.save(|c| c.hibernation.excluded.retain(|n| !eq_ci(n, &name)));
            a.fill();
            a.ctx.status(TAB, f("Hib_Unexcluded", &[("app", &a.title(&name))]));
        });
        let a = me.clone();
        g.on_act(move |i, k| {
            let Some(c) = a.data.borrow().watch.get(i as usize).cloned() else { return };
            let title = describe(&c.name, c.path.as_deref());
            if k == 1 { a.exclude(&c.name, &title) } else { a.sleep(c.name, title) };
        });
        me
    }

    fn labels(&self) {
        let win = self.ctx.win();
        let g = win.global::<Hib>();
        g.set_tabs_levels(strings(LEVELS.map(t)));
        g.set_picker(t("Hib_PickerHint").into());
        g.set_excluded(self.excluded.data());
        g.set_sleeping(self.sleeping.data());
        g.set_watch(self.watch.data());
        self.fill();
    }

    fn title(&self, name: &str) -> String {
        describe(name, self.data.borrow().paths.get(&name.to_lowercase()).map(String::as_str))
    }

    /// Hỏi phần chạy ngầm và đọc RAM, chính sách của trình duyệt.
    fn read(self: &Rc<Self>) {
        if self.reading.replace(true) {
            return;
        }
        let me = self.clone();
        let job = || {
            let mut ram = HashMap::<String, i64>::new();
            for p in process::snapshot() {
                *ram.entry(p.name.to_lowercase()).or_default() += p.ram;
            }
            let status: Status = ask(cmd::STATUS, ()).unwrap_or_default();
            // Đọc sẵn tên app ở đây (phải mở từng file exe), luồng giao diện chỉ lấy lại.
            status.candidates.iter().for_each(|c| _ = describe(&c.name, c.path.as_deref()));
            Read { status, ram }
        };
        work(job, move |r| {
            me.reading.set(false);
            {
                let mut d = me.data.borrow_mut();
                for (name, path) in r.status.candidates.iter().filter_map(|c| Some((c.name.to_lowercase(), c.path.clone()?))) {
                    d.paths.insert(name, path);
                }
                d.asleep = r.status.asleep;
                d.asleep.sort_by_key(|a| a.since);
                d.watch = r.status.candidates;
                d.watch.retain(|c| !matches!(c.verdict, Verdict::NoWindow | Verdict::Protected | Verdict::AlreadyAsleep));
                d.watch.sort_by_key(|c| (c.verdict == Verdict::InUse, -c.idle_seconds));
            }
            me.fill();
            me.fill_browsers(&r.ram);
        });
    }

    fn fill_browsers(&self, ram: &HashMap<String, i64>) {
        for (i, b) in Browser::ALL.into_iter().enumerate() {
            let Some(row) = self.browsers.row_data(i) else { continue };
            let new = if row.installed {
                let p = policies::read(b);
                let (state, tone) = match p.enabled {
                    Some(1) => (f("TabSleep_StateOn", &[("level", &t(LEVELS[p.savings.unwrap_or(1).min(2) as usize]))]), tone::GOOD),
                    Some(0) => (t("TabSleep_StateBlocked"), tone::WARN),
                    _ => (t("TabSleep_StateOff"), tone::NORMAL),
                };
                BrowserRow { state: state.into(), tone, ram: format_bytes(ram.get(b.info().process).copied().unwrap_or(0)).into(), ..row.clone() }
            } else {
                BrowserRow { state: t("TabSleep_NotInstalled").into(), ..row.clone() }
            };
            if new != row {
                self.browsers.set_row_data(i, new);
            }
        }
    }

    fn fill(&self) {
        let c = self.ctx.host.config();
        let win = self.ctx.win();
        let g = win.global::<Hib>();

        let list = &c.hibernation.excluded;
        let mut names: Vec<String> = self.added.borrow().iter().filter(|n| contains_ci(list, n)).cloned().collect();
        let fresh = names.len();
        let mut rest: Vec<String> = list.iter().filter(|n| !contains_ci(&names, n)).cloned().collect();
        rest.sort_by_key(|n| n.to_lowercase());
        names.extend(rest);
        let line = |(i, n): (usize, &String)| {
            let new = if i < fresh { badge(t("Hib_JustAdded"), tone::GOOD, "") } else { txt("") };
            let cells = vec![txt(self.title(n)).mark(icons::LOCK_CLOSED, tone::ACCENT), new, num(n.as_str()).tone(tone::MUTED), links(&[&t("Hib_Remove")])];
            Line { selected: eq_ci(n, &self.selected.borrow()), ..cells.into() }
        };
        self.excluded.set(names.iter().enumerate().map(line).collect());
        g.set_excluded_count(names.len() as i32);
        self.data.borrow_mut().excluded = names;

        let d = self.data.borrow();
        let line = |a: &Sleeping| -> Line {
            let since = a.since.with_timezone(&chrono::Local).format("%H:%M").to_string();
            let title = describe(&a.name, d.paths.get(&a.name.to_lowercase()).map(String::as_str));
            vec![txt(title).mark(icons::WEATHER_MOON, tone::ACCENT), num(since), num(format_bytes(a.ram)), num(a.processes.to_string()), links(&[&t("Hib_Wake")])].into()
        };
        self.sleeping.set(d.asleep.iter().map(line).collect());
        g.set_sleeping_count(d.asleep.len() as i32);
        g.set_sleeping_summary(f("Hib_SleepingSummary", &[("count", &d.asleep.len()), ("ram", &format_bytes(d.asleep.iter().map(|a| a.ram).sum()))]).into());

        let wait = c.hibernation.idle_minutes as i64 * 60;
        let line = |c: &SleepCandidate| -> Line {
            use Verdict::*;
            let status = match c.verdict {
                InUse if c.idle_seconds < 60 => t("Hib_V_Active"),
                InUse => f("Hib_V_SleepIn", &[("time", &duration((wait - c.idle_seconds).max(60) as f64))]),
                v => t(&format!("Hib_V_{v:?}")),
            };
            let status = match c.verdict {
                Hibernate => txt(status).mark(icons::CHECKMARK_CIRCLE, tone::GOOD),
                Excluded | PlayingAudio | OwnsClipboard | Busy => txt(status).mark(icons::WARNING, tone::WARN),
                _ => txt(status).mark(icons::INFO, tone::MUTED),
            };
            let can_sleep = matches!(c.verdict, Hibernate | InUse | NotMinimized | TooSmall);
            let on = |yes: bool, key: &str| if yes { t(key) } else { String::new() };
            let act = links(&[&on(can_sleep, "Hib_SleepNow"), &on(c.verdict != Excluded, "Hib_Never")]);
            vec![txt(describe(&c.name, c.path.as_deref())).tip(c.name.as_str()), num(duration(c.idle_seconds as f64)), status, act].into()
        };
        self.watch.set(d.watch.iter().map(line).collect());
        g.set_watch_count(d.watch.len() as i32);
    }

    /// Thêm vào danh sách không bao giờ ngủ (lưu ngay) và đánh thức nếu đang ngủ. Trả false nếu app không hợp lệ.
    fn exclude(self: &Rc<Self>, name: &str, title: &str) -> bool {
        let name = normalize_name(name).to_string();
        let ok = can_exclude(&name);
        let status = if !ok {
            t("Hib_PickerInvalid")
        } else if self.ctx.host.config().hibernation.is_excluded(&name) {
            f("Hib_AlreadyExcluded", &[("app", &title)])
        } else {
            self.added.borrow_mut().retain(|n| !eq_ci(n, &name));
            self.added.borrow_mut().insert(0, name.clone());
            self.ctx.save(|c| c.hibernation.excluded.push(name.clone()));
            let (me, wake) = (self.clone(), name.clone());
            work(move || tell(cmd::WAKE, wake), move |_| me.read());
            f("Hib_Excluded", &[("app", &title)])
        };
        *self.selected.borrow_mut() = name;
        self.fill();
        self.ctx.status(TAB, status);
        ok
    }

    fn add_by_name(self: &Rc<Self>) {
        let win = self.ctx.win();
        let g = win.global::<Hib>();
        let text = g.get_name();
        let name = normalize_name(&text);
        if name.is_empty() {
            return;
        }
        let title = self.picked.borrow().as_ref().filter(|p| eq_ci(&p.0, name)).map_or_else(|| self.title(name), |p| p.1.clone());
        let had = self.ctx.host.config().hibernation.is_excluded(name);
        if !self.exclude(name, &title) {
            return; // giữ chữ trong ô để sửa
        }
        g.set_name("".into());
        g.set_picker(t("Hib_PickerHint").into());
        self.picked.take();
        if !had {
            self.ctx.status(TAB, f("Hib_AddedSaved", &[("app", &title)]));
        }
    }

    fn pick(self: &Rc<Self>) {
        let me = self.clone();
        let say = move |s: String| me.ctx.win().global::<Hib>().set_picker(s.into());
        self.ctx.win().global::<Hib>().set_picking(true);
        let me = self.clone();
        let hover = {
            let say = say.clone();
            move |h: Option<HWND>| {
                say(match h.and_then(app_of) {
                    None => t("Hib_PickerNone"),
                    Some((name, _)) if eq_ci(&name, processes::SELF) => t("Hib_PickerSelf"),
                    Some((name, title)) => {
                        let listed = me.ctx.host.config().hibernation.is_excluded(&name);
                        f(if listed { "Hib_PickerOverListed" } else { "Hib_PickerOver" }, &[("app", &title), ("name", &name)])
                    }
                })
            }
        };
        let me = self.clone();
        // Thả lên cửa sổ app: điền tên tiến trình vào ô nhập để xác nhận, bấm "Thêm" mới thêm và lưu.
        picker::start(hover, move |r| {
            let win = me.ctx.win();
            let g = win.global::<Hib>();
            g.set_picking(false);
            let Some(h) = r else { return say(t("Hib_PickerHint")) };
            let Some((name, title)) = h.and_then(app_of).filter(|a| can_exclude(&a.0)) else {
                let mine = h.and_then(app_of).is_some_and(|a| eq_ci(&a.0, processes::SELF));
                return say(t(if mine { "Hib_PickerSelf" } else { "Hib_PickerInvalid" }));
            };
            g.set_name(name.as_str().into());
            say(if me.ctx.host.config().hibernation.is_excluded(&name) {
                f("Hib_AlreadyExcluded", &[("app", &title)])
            } else {
                f("Hib_PickerConfirm", &[("app", &title), ("name", &name)])
            });
            *me.picked.borrow_mut() = Some((name, title));
            g.set_focus_name(g.get_focus_name() + 1);
        });
    }

    fn sleep(self: &Rc<Self>, name: String, title: String) -> bool {
        let me = self.clone();
        self.ctx.run(TAB, move |_| ask::<Verdict>(cmd::SLEEP, name), move |r| {
            me.read();
            match r {
                Ok(Verdict::Hibernate) => f("Hib_Slept", &[("app", &title)]),
                Ok(v) => f("Hib_CannotSleep", &[("app", &title), ("reason", &t(&format!("Hib_V_{v:?}")))]),
                Err(e) => error_text(e),
            }
        });
        true
    }

    fn save(self: &Rc<Self>) {
        let win = self.ctx.win();
        let g = win.global::<Hib>();
        let old = self.ctx.host.config();
        let number = |s: SharedString, old: i32, low: i32, high: i32| s.trim().parse::<i32>().map_or(old, |v| v.clamp(low, high));
        let idle = number(g.get_idle(), old.hibernation.idle_minutes, 1, 1440);
        let min_ram = number(g.get_min_ram(), old.hibernation.min_ram_mb, 0, 100_000);
        let (valid, invalid) = parse_exceptions(&g.get_tabs_exceptions());
        let browsers: Vec<Browser> = Browser::ALL.into_iter().zip(self.browsers.iter()).filter(|(_, r)| r.on).map(|(b, _)| b).collect();
        let savings = [Savings::Moderate, Savings::Balanced, Savings::Maximum][g.get_tabs_level().clamp(0, 2) as usize];
        let (enabled, tabs) = (g.get_enabled(), g.get_tabs_enabled());
        self.ctx.save(|c| {
            let h = &mut c.hibernation;
            (h.enabled, h.idle_minutes, h.only_minimized, h.min_ram_mb) = (enabled, idle, g.get_only_minimized(), min_ram);
            let s = &mut c.tab_sleep;
            (s.enabled, s.savings, s.browsers, s.exceptions) = (tabs, savings, browsers.clone(), valid.clone());
        });
        g.set_idle(idle.to_string().into());
        g.set_min_ram(min_ram.to_string().into());
        g.set_tabs_exceptions(valid.join("\n").into());
        g.set_tabs_note("".into());
        if !enabled {
            work(|| tell(cmd::WAKE, ""), |_| {});
        }
        self.ctx.status(TAB, t("Saved"));
        if !tabs && !old.tab_sleep.enabled {
            return self.read(); // không đổi gì với trình duyệt
        }
        let request = TabSleepRequest { enabled: tabs, savings: savings as i32, browsers: browsers.iter().map(|b| b.key()).collect(), exceptions: valid };
        let me = self.clone();
        self.ctx.run(TAB, move |_| tabsleep::apply(&request), move |r| {
            let mut notes = vec![];
            match r {
                Err(Failure::Cancelled) => notes.push(t("TabSleep_UacCancelled")),
                Err(Failure::Error(e)) => {
                    log::error("tab-sleep", &e);
                    notes.push(f("TabSleep_Failed", &[("error", &e)]));
                }
                Ok(done) => {
                    notes.push(t(if tabs { "TabSleep_Applied" } else { "TabSleep_Removed" }));
                    let blocked: Vec<&str> = Browser::ALL.into_iter().filter(|b| done.iter().any(|r| r.browser == b.key() && !r.conflicts.is_empty())).map(|b| b.info().name).collect();
                    if !blocked.is_empty() {
                        notes.push(f("TabSleep_Conflict", &[("browsers", &blocked.join(", "))]));
                    }
                }
            }
            if !invalid.is_empty() {
                notes.push(f("TabSleep_InvalidSkipped", &[("items", &invalid.join(", "))]));
            }
            me.ctx.win().global::<Hib>().set_tabs_note(notes.join(" ").into());
            me.read();
            t("Saved")
        });
    }
}

impl Page for Rc<HibernationTab> {
    fn show(&self) {
        self.added.borrow_mut().clear();
        self.selected.borrow_mut().clear();
        self.fill(); // có thể vừa thêm từ tab Tiến trình
        self.read();
    }

    fn tick(&self) {
        self.read();
    }

    fn relabel(&self) {
        self.labels();
        self.read();
    }
}
