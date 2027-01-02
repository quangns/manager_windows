//! Dọn dẹp: chạy thử, xem lại danh sách file, dọn mục đã chọn, đặt lịch, lịch sử.
use super::*;
use crate::bridge::service;
use crate::texts::number;
use mw_core::cleanup::*;
use mw_core::i18n::lang;
use mw_core::ipc::{self, CleanupDone, RuleEstimate, RunCleanup};
use mw_core::schedule::{Day, Frequency};
use mw_core::storage::CleanupRun;
use mw_core::util::*;
use mw_win::{files, sys};

const TAB: usize = 2;
const FREQUENCIES: [Frequency; 3] = [Frequency::Off, Frequency::Daily, Frequency::Weekly];

struct Rule {
    rule: CleanupRule,
    checked: bool,
    /// (dung lượng, số file) sau khi chạy thử.
    estimate: Option<(String, String)>,
    can_review: bool,
    reviewed: bool,
}

impl Rule {
    fn is_bin(&self) -> bool {
        self.rule.kind == RuleKind::RecycleBin
    }
    fn needs_review(&self) -> bool {
        self.rule.risk == RuleRisk::Review
    }
    fn name(&self) -> &str {
        self.rule.display_name(lang())
    }
    fn line(&self) -> Line {
        let (size, files) = self.estimate.clone().unwrap_or(("—".into(), String::new()));
        let risk = match () {
            _ if self.reviewed => badge(t("Clean_Reviewed"), tone::GOOD, icons::CHECKMARK),
            _ if self.needs_review() => badge(t("Risk_Review"), tone::WARN, icons::WARNING),
            _ => txt(""),
        };
        let review = if self.can_review { t(if self.is_bin() { "Clean_OpenRecycleBin" } else { "Clean_Review" }) } else { String::new() };
        vec![check(self.checked), txt(self.name()), risk, badge(t(if self.rule.scope == RuleScope::System { "Scope_System" } else { "Scope_User" }), tone::NORMAL, ""), num(files), num(size), links(&[&review])].into()
    }
}

/// Danh sách file của một mục đang được xem lại; chỉ khi bấm Xong mới áp dụng.
#[derive(Default)]
struct Reviewing {
    rule: usize,
    files: Vec<(Candidate, bool)>,
    shown: Vec<usize>,
    filter: String,
}

pub struct CleanupTab {
    ctx: Rc<Ctx>,
    grid: Grid,
    history: Grid,
    rules: RefCell<Vec<Rule>>,
    plan: RefCell<Option<CleanupPlan>>,
    /// File người dùng bỏ tick khi xem lại: giữ lại, không xoá.
    kept: RefCell<CiSet>,
    review: Rc<RefCell<Reviewing>>,
    review_grid: Grid,
    review_rows: Rc<Big>,
}

fn day_name(d: Day) -> &'static str {
    let i = d as usize;
    if lang() == "vi" { ["Chủ nhật", "Thứ hai", "Thứ ba", "Thứ tư", "Thứ năm", "Thứ sáu", "Thứ bảy"][i] } else { ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"][i] }
}

fn with_system(text: String, ok: bool) -> String {
    if ok { text } else { format!("{text} {}", t("Clean_SystemNeedsService")) }
}

fn bullets<'a>(names: impl Iterator<Item = &'a str>) -> String {
    names.map(|n| format!("\n• {n}")).collect()
}

impl CleanupTab {
    pub fn new(ctx: Rc<Ctx>) -> Rc<Self> {
        let review = Rc::new(RefCell::new(Reviewing::default()));
        let r = review.clone();
        let make = move |i: usize| {
            let r = r.borrow();
            let Some((c, on)) = r.shown.get(i).and_then(|i| r.files.get(*i)) else { return vec![].into() };
            // Đường dẫn tương đối so với thư mục gốc của luật cho dễ đọc; đường dẫn đầy đủ ở chú thích.
            let short = c.path.get(c.root.len()..).filter(|_| is_under(&c.path, &c.root)).map_or(c.path.as_str(), |s| s.trim_start_matches('\\'));
            let modified = c.modified.with_timezone(&chrono::Local).format("%d/%m/%Y %H:%M");
            vec![check(*on), txt(short).tip(c.path.as_str()), num(format_bytes(c.size)), num(modified.to_string()).tone(tone::MUTED), links(&[&t("Sug_OpenFolder")])].into()
        };
        let me = Rc::new(CleanupTab {
            grid: Grid::new(vec![fixed("", 24.0), flex("Col_Rule", 1.0), fixed("", 116.0), fixed("Col_Scope", 100.0), fixed("Col_Files", 72.0).right(), fixed("Col_Estimate", 90.0).right(), fixed("", 110.0)], (0, false)),
            history: Grid::new(vec![fixed("Col_Time", 150.0), fixed("Col_Trigger", 160.0), fixed("Col_Freed", 120.0).right(), fixed("Col_Deleted", 90.0).right(), fixed("Col_Skipped", 90.0).right()], (0, false)),
            rules: Default::default(),
            plan: Default::default(),
            kept: Default::default(),
            review,
            review_grid: Grid::new(vec![fixed("Col_Delete", 34.0), flex("Col_Path", 1.0).sort(), fixed("Col_Size", 90.0).right().sort(), fixed("Col_Modified", 130.0).right().sort(), fixed("", 100.0)], (2, true)),
            review_rows: Big::new(make),
            ctx,
        });
        me.init();
        me
    }

    fn init(self: &Rc<Self>) {
        let host = &self.ctx.host;
        *self.rules.borrow_mut() = host.rules().into_iter().map(|r| Rule { checked: host.rule_enabled(&r), rule: r, estimate: None, can_review: false, reviewed: false }).collect();
        let win = self.ctx.win();
        let g = win.global::<Cleanup>();
        let s = &host.config().cleanup.schedule;
        g.set_frequency(FREQUENCIES.iter().position(|f| *f == s.frequency).unwrap_or(0) as i32);
        g.set_day(s.day as i32);
        g.set_hour(s.hour);
        g.set_idle(s.require_idle_minutes.to_string().into());
        g.set_skip_battery(s.skip_on_battery);
        g.set_hours(strings((0..24).map(|h| format!("{h:02}:00"))));
        self.labels();

        let a = self.clone();
        g.on_scan(move || a.scan());
        let a = self.clone();
        g.on_run(move || a.run());
        let a = self.clone();
        g.on_toggle(move |i, on| {
            if let Some(r) = a.rules.borrow_mut().get_mut(i as usize) {
                r.checked = on;
            }
            a.fill();
        });
        let a = self.clone();
        g.on_review(move |i| a.open_review(i as usize));
        let a = self.clone();
        g.on_save(move || a.save());

        let v = win.global::<Review>();
        let a = self.clone();
        v.on_filter(move |s| {
            a.review.borrow_mut().filter = s.to_lowercase();
            a.arrange();
        });
        let a = self.clone();
        v.on_sort(move |c| {
            a.review_grid.sort_by(c as usize);
            a.arrange();
        });
        let a = self.clone();
        v.on_toggle(move |i, on| a.include(Some(i as usize), on));
        let a = self.clone();
        v.on_toggle_all(move |on| a.include(None, on));
        let a = self.clone();
        v.on_reveal(move |i| {
            let r = a.review.borrow();
            r.shown.get(i as usize).inspect(|i| _ = files::reveal(&r.files[**i].0.path));
        });
        let a = self.clone();
        v.on_close(move |apply| a.close_review(apply));
    }

    fn labels(&self) {
        let win = self.ctx.win();
        let g = win.global::<Cleanup>();
        g.set_rules(self.grid.data());
        g.set_history(self.history.data());
        g.set_frequencies(strings([t("Freq_Off"), t("Freq_Daily"), t("Freq_Weekly")]));
        g.set_days(strings(Day::ALL.map(day_name)));
        self.fill();
    }

    fn fill(&self) {
        self.grid.set(self.rules.borrow().iter().map(|r| r.line()).collect());
    }

    fn load_history(self: &Rc<Self>) {
        let (host, me) = (self.ctx.host.clone(), self.clone());
        let line = |r: &CleanupRun| -> Line {
            let time = r.finished.with_timezone(&chrono::Local).format("%d/%m/%Y %H:%M").to_string();
            vec![num(time), txt(t(&format!("Trigger_{}", r.trigger))), num(format_bytes(r.freed)), num(number(r.deleted as i64)), num(number(r.failed as i64))].into()
        };
        work(move || host.db.recent_cleanups(15).unwrap_or_default(), move |v| me.history.set(v.iter().map(line).collect()));
    }

    /// Chạy thử: tính dung lượng từng luật, chưa xoá gì.
    fn scan(self: &Rc<Self>) {
        let rules: Vec<CleanupRule> = self.rules.borrow().iter().filter(|r| r.rule.scope == RuleScope::User).map(|r| r.rule.clone()).collect();
        let me = self.clone();
        let job = move |_: &Host| {
            sys::calm_thread();
            let plan = plan(&rules, now(), &files::Shell, &Cancel::default());
            (plan, service::<Vec<RuleEstimate>>(ipc::cmd::PREVIEW_SYSTEM_CLEANUP, ()))
        };
        self.ctx.run(TAB, job, move |(plan, system)| {
            let estimates = system.as_deref().unwrap_or_default();
            for r in me.rules.borrow_mut().iter_mut() {
                if r.rule.scope == RuleScope::System {
                    let e = estimates.iter().find(|e| e.rule_id == r.rule.id);
                    let none = if system.is_ok() { "0 B" } else { "?" };
                    r.estimate = Some((e.map_or(none.into(), |e| format_bytes(e.bytes)), e.map(|e| number(e.files)).unwrap_or_default()));
                }
            }
            *me.plan.borrow_mut() = Some(plan);
            // Danh sách file đã đổi: phải xem lại từ đầu.
            me.rules.borrow_mut().iter_mut().for_each(|r| r.reviewed = false);
            me.estimate();
            let total = me.user_bytes() + estimates.iter().map(|e| e.bytes).sum::<i64>();
            with_system(f("Clean_ScanResult", &[("size", &format_bytes(total))]), system.is_ok())
        });
    }

    fn user_bytes(&self) -> i64 {
        let (plan, kept) = (self.plan.borrow(), self.kept.borrow());
        let files = |r: &RulePlan| r.files.iter().filter(|f| !kept.contains(&f.path)).map(|f| f.size).sum::<i64>();
        plan.iter().flat_map(|p| &p.rules).map(|r| if r.rule.kind == RuleKind::RecycleBin { r.bytes } else { files(r) }).sum()
    }

    /// Số liệu từng mục của người dùng sau khi trừ file muốn giữ.
    fn estimate(&self) {
        let (plan, kept) = (self.plan.borrow(), self.kept.borrow());
        for r in self.rules.borrow_mut().iter_mut() {
            let Some(rp) = plan.as_ref().and_then(|p| p.rules.iter().find(|p| p.rule.id == r.rule.id)) else { continue };
            r.can_review = r.is_bin() || !rp.files.is_empty();
            r.estimate = Some(if r.is_bin() {
                (format_bytes(rp.bytes), String::new())
            } else {
                let (n, size) = rp.files.iter().filter(|f| !kept.contains(&f.path)).fold((0, 0), |(n, s), f| (n + 1, s + f.size));
                let skipped = rp.files.len() as i64 - n;
                let count = if skipped == 0 { number(n) } else { f("Clean_FilesKept", &[("count", &number(n)), ("kept", &number(skipped))]) };
                (format_bytes(size), count)
            });
        }
        self.fill();
    }

    fn run(self: &Rc<Self>) {
        if self.ctx.busy(TAB) {
            return;
        }
        let rules = self.rules.borrow();
        let chosen: Vec<&Rule> = rules.iter().filter(|r| r.checked).collect();
        if chosen.is_empty() {
            return;
        }
        // Mục "nên xem lại" phải được xem danh sách file trước khi dọn.
        let scanned = self.plan.borrow().is_some();
        let unseen: Vec<&str> = chosen.iter().filter(|r| r.needs_review() && !r.reviewed && (r.can_review || !scanned)).map(|r| r.name()).collect();
        if !unseen.is_empty() {
            return self.ctx.info(&f("Clean_ReviewRequired", &[("rules", &bullets(unseen.into_iter()))]));
        }
        if !self.ctx.confirm(&f("Clean_ConfirmRun", &[("rules", &bullets(chosen.iter().map(|r| r.name())))])) {
            return;
        }
        let ids = |s: RuleScope| chosen.iter().filter(|r| r.rule.scope == s).map(|r| r.rule.id.clone()).collect::<Vec<_>>();
        let (user_ids, system_ids, all_ids) = (ids(RuleScope::User), ids(RuleScope::System), chosen.iter().map(|r| r.rule.id.clone()).collect::<Vec<_>>());
        let user_rules: Vec<CleanupRule> = chosen.iter().filter(|r| r.rule.scope == RuleScope::User).map(|r| r.rule.clone()).collect();
        drop(chosen);
        drop(rules);
        // Dùng lại kết quả chạy thử nếu có, nhưng chỉ các luật đã tick; lúc xoá từng file vẫn được kiểm tra lại.
        let (old, kept) = (self.plan.take(), self.kept.take());
        let me = self.clone();
        let job = move |host: &Host| {
            sys::calm_thread();
            let ct = Cancel::default();
            let mut p = old.unwrap_or_else(|| plan(&user_rules, now(), &files::Shell, &ct)).without(&kept);
            p.rules.retain(|r| user_ids.contains(&r.rule.id));
            let r = host.clean(&p, "manual", &ct);
            let system = if system_ids.is_empty() { Ok(CleanupDone::default()) } else { service::<CleanupDone>(ipc::cmd::RUN_SYSTEM_CLEANUP, RunCleanup { rule_ids: system_ids }) };
            // Nhớ lựa chọn để lần dọn theo lịch dùng đúng các luật này.
            let _ = host.update(|c| c.cleanup.enabled_rule_ids = Some(all_ids));
            bridge::tell(cmd::RELOAD, ());
            (r, system)
        };
        self.ctx.run(TAB, job, move |(r, system)| {
            for r in me.rules.borrow_mut().iter_mut() {
                (r.estimate, r.can_review, r.reviewed) = (None, false, false);
            }
            me.fill();
            me.load_history();
            let ok = system.is_ok();
            let s = system.unwrap_or_default();
            let text = f("Clean_Result", &[("size", &format_bytes(r.freed + s.freed_bytes)), ("deleted", &number(r.deleted as i64 + s.deleted as i64)), ("failed", &number(r.failed as i64 + s.failed as i64))]);
            with_system(text, ok)
        });
    }

    fn save(&self) {
        let win = self.ctx.win();
        let g = win.global::<Cleanup>();
        let idle = g.get_idle().trim().parse::<i32>().unwrap_or(0).max(0);
        g.set_idle(idle.to_string().into());
        let ids = self.rules.borrow().iter().filter(|r| r.checked).map(|r| r.rule.id.clone()).collect();
        self.ctx.save(|c| {
            let s = &mut c.cleanup.schedule;
            s.frequency = FREQUENCIES[g.get_frequency().clamp(0, 2) as usize];
            s.day = Day::ALL[g.get_day().clamp(0, 6) as usize];
            s.hour = g.get_hour().clamp(0, 23);
            s.require_idle_minutes = idle;
            s.skip_on_battery = g.get_skip_battery();
            c.cleanup.enabled_rule_ids = Some(ids);
        });
        self.ctx.status(TAB, t("Saved"));
    }

    // ---------- Xem lại danh sách file ----------

    fn open_review(self: &Rc<Self>, i: usize) {
        let (id, bin, name, risky) = match self.rules.borrow().get(i) {
            Some(r) => (r.rule.id.clone(), r.is_bin(), r.name().to_string(), r.needs_review()),
            None => return,
        };
        if bin {
            files::open("shell:RecycleBinFolder");
            self.rules.borrow_mut()[i].reviewed = true;
            return self.fill();
        }
        let plan = self.plan.borrow();
        let Some(rp) = plan.as_ref().and_then(|p| p.rules.iter().find(|p| p.rule.id == id)) else { return };
        let kept = self.kept.borrow();
        *self.review.borrow_mut() = Reviewing { rule: i, files: rp.files.iter().map(|f| (f.clone(), !kept.contains(&f.path))).collect(), ..Default::default() };
        let win = self.ctx.win();
        let v = win.global::<Review>();
        v.set_title(f("Review_Title", &[("rule", &name)]).into());
        v.set_risky(risky);
        self.arrange();
        v.set_open(true);
    }

    /// Lọc và sắp xếp lại danh sách đang xem.
    fn arrange(&self) {
        let (by, desc) = self.review_grid.order.get();
        let mut guard = self.review.borrow_mut();
        let r = &mut *guard;
        let mut v: Vec<usize> = (0..r.files.len()).filter(|i| r.filter.is_empty() || r.files[*i].0.path.to_lowercase().contains(&r.filter)).collect();
        let file = |i: &usize| &r.files[*i].0;
        match by {
            1 => v.sort_by_cached_key(|i| file(i).path.to_lowercase()),
            3 => v.sort_by_key(|i| file(i).modified),
            _ => v.sort_by_key(|i| file(i).size),
        }
        if desc {
            v.reverse();
        }
        r.shown = v;
        let n = r.shown.len();
        drop(guard);
        self.review_rows.reset(n);
        self.ctx.win().global::<Review>().set_files(self.review_grid.data_of(self.review_rows.clone()));
        self.summary();
    }

    /// Tick hoặc bỏ tick một file, hoặc mọi file đang hiện.
    fn include(&self, one: Option<usize>, on: bool) {
        let mut guard = self.review.borrow_mut();
        let r = &mut *guard;
        for i in r.shown.iter().enumerate().filter(|(i, _)| one.is_none_or(|o| o == *i)).map(|(_, i)| *i) {
            r.files[i].1 = on;
        }
        drop(guard);
        match one {
            Some(i) => self.review_rows.touch(i),
            None => self.review_rows.touch_all(),
        }
        self.summary();
    }

    fn summary(&self) {
        let r = self.review.borrow();
        let sum = |on: bool| r.files.iter().filter(|f| f.1 == on).fold((0i64, 0i64), |(n, s), f| (n + 1, s + f.0.size));
        let (gone, kept) = (sum(true), sum(false));
        let s = f("Review_Summary", &[("count", &number(gone.0)), ("size", &format_bytes(gone.1)), ("kept", &number(kept.0)), ("keptSize", &format_bytes(kept.1))]);
        self.ctx.win().global::<Review>().set_summary(s.into());
    }

    fn close_review(&self, apply: bool) {
        self.ctx.win().global::<Review>().set_open(false);
        let r = self.review.take();
        self.review_rows.reset(0);
        if !apply {
            return;
        }
        let mut kept = self.kept.borrow_mut();
        for (f, on) in &r.files {
            if *on { kept.remove(&f.path) } else { kept.insert(&f.path) };
        }
        drop(kept);
        if let Some(rule) = self.rules.borrow_mut().get_mut(r.rule) {
            rule.reviewed = true;
        }
        self.estimate();
        self.ctx.status(TAB, f("Clean_ScanResult", &[("size", &format_bytes(self.user_bytes()))]));
    }
}

impl Page for Rc<CleanupTab> {
    fn show(&self) {
        self.load_history();
    }
    fn relabel(&self) {
        self.labels();
        self.load_history();
    }
}
