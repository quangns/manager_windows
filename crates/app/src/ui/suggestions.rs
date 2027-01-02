//! Gợi ý file: quét các thư mục cá nhân và các ổ dữ liệu, chỉ đưa vào Thùng rác khi người dùng chọn.
use super::*;
use crate::texts::number;
use mw_core::cleanup::Deleter;
use mw_core::suggestions::{self, FileSuggestion, Scope, SuggestionKind};
use mw_core::util::*;
use mw_win::{files, sys};
use std::time::Instant;

const TAB: usize = 3;
const KINDS: [(SuggestionKind, &str); 4] = [
    (SuggestionKind::Stale, "Kind_Stale"),
    (SuggestionKind::LargeFile, "Kind_LargeFile"),
    (SuggestionKind::OldInstaller, "Kind_OldInstaller"),
    (SuggestionKind::Duplicate, "Kind_Duplicate"),
];

fn kind_name(k: SuggestionKind) -> String {
    t(KINDS.iter().find(|x| x.0 == k).map_or("", |x| x.1))
}

#[derive(Default)]
struct Items {
    all: Vec<(FileSuggestion, bool)>,
    shown: Vec<usize>,
}

pub struct SuggestionsTab {
    ctx: Rc<Ctx>,
    items: Rc<RefCell<Items>>,
    grid: Grid,
    rows: Rc<Big>,
    /// Tên các ổ đang hiện ("D:"), đúng thứ tự ô tick.
    drives: RefCell<Vec<String>>,
    running: RefCell<Option<Cancel>>,
}

impl SuggestionsTab {
    pub fn new(ctx: Rc<Ctx>) -> Rc<Self> {
        let items = Rc::new(RefCell::new(Items::default()));
        let data = items.clone();
        let make = move |i: usize| {
            let d = data.borrow();
            let Some((s, on)) = d.shown.get(i).map(|i| &d.all[*i]) else { return vec![].into() };
            let used = s.last_used.with_timezone(&chrono::Local).format("%d/%m/%Y").to_string();
            vec![check(*on), badge(kind_name(s.kind), tone::NORMAL, ""), txt(s.path.as_str()).tip(s.path.as_str()), num(format_bytes(s.size)), num(used), links(&[&t("Sug_OpenFolder")])].into()
        };
        let columns = vec![fixed("", 24.0), fixed("Col_Kind", 140.0).sort(), flex("Col_Path", 1.0).sort(), fixed("Col_Size", 90.0).right().sort(), fixed("Col_LastUsed", 100.0).right().sort(), fixed("", 100.0)];
        let me = Rc::new(SuggestionsTab { ctx, items, grid: Grid::new(columns, (usize::MAX, false)), rows: Big::new(make), drives: Default::default(), running: Default::default() });
        let win = me.ctx.win();
        let g = win.global::<Suggest>();
        g.set_roots(me.ctx.host.config().cleanup.suggestion_roots.join("\n").into());
        me.labels();
        let a = me.clone();
        g.on_scan(move || a.scan());
        let a = me.clone();
        g.on_stop(move || _ = a.running.borrow().as_ref().inspect(|c| c.cancel()));
        let a = me.clone();
        g.on_pick_drive(move |i, on| a.pick_drive(i as usize, on));
        let a = me.clone();
        g.on_recycle(move || a.recycle());
        let a = me.clone();
        g.on_filter(move || a.arrange());
        let a = me.clone();
        g.on_sort(move |c| {
            a.grid.sort_by(c as usize);
            a.arrange();
        });
        let a = me.clone();
        g.on_toggle(move |i, on| a.select(Some(i as usize), on));
        let a = me.clone();
        g.on_select_all(move || a.select(None, true));
        let a = me.clone();
        g.on_reveal(move |i| {
            let d = a.items.borrow();
            d.shown.get(i as usize).inspect(|i| _ = files::reveal(&d.all[**i].0.path));
        });
        me
    }

    fn labels(&self) {
        let win = self.ctx.win();
        let g = win.global::<Suggest>();
        g.set_kinds(strings(std::iter::once(t("Kind_All")).chain(KINDS.iter().map(|k| t(k.1)))));
        self.arrange();
    }

    fn arrange(&self) {
        let win = self.ctx.win();
        let g = win.global::<Suggest>();
        let kind = KINDS.get((g.get_kind() - 1) as usize).map(|k| k.0);
        let (by, desc) = self.grid.order.get();
        let mut guard = self.items.borrow_mut();
        let d = &mut *guard;
        let at = |i: &usize| &d.all[*i].0;
        let mut v: Vec<usize> = (0..d.all.len()).filter(|i| kind.is_none_or(|k| at(i).kind == k)).collect();
        match by {
            1 => v.sort_by_key(|i| at(i).kind as i32),
            2 => v.sort_by_cached_key(|i| at(i).path.to_lowercase()),
            3 => v.sort_by_key(|i| at(i).size),
            4 => v.sort_by_key(|i| at(i).last_used),
            _ => {}
        }
        if desc {
            v.reverse();
        }
        d.shown = v;
        let n = d.shown.len();
        drop(guard);
        self.rows.reset(n);
        g.set_files(self.grid.data_of(self.rows.clone()));
        self.summary();
    }

    fn select(&self, one: Option<usize>, on: bool) {
        let mut guard = self.items.borrow_mut();
        let d = &mut *guard;
        for (_, i) in d.shown.iter().enumerate().filter(|(i, _)| one.is_none_or(|o| o == *i)) {
            d.all[*i].1 = on;
        }
        drop(guard);
        match one {
            Some(i) => self.rows.touch(i),
            None => self.rows.touch_all(),
        }
        self.summary();
    }

    fn selected(&self) -> (i64, i64) {
        self.items.borrow().all.iter().filter(|x| x.1).fold((0, 0), |(n, s), x| (n + 1, s + x.0.size))
    }

    fn summary(&self) {
        let (n, size) = self.selected();
        self.ctx.win().global::<Suggest>().set_summary(f("Sug_Selected", &[("count", &number(n)), ("size", &format_bytes(size))]).into());
    }

    /// Đọc lại danh sách ổ mỗi lần mở tab: ổ có thể mới cắm vào hoặc rút ra.
    fn load_drives(self: &Rc<Self>) {
        let me = self.clone();
        work(files::data_drives, move |v| {
            let skipped = me.ctx.host.config().cleanup.suggestion_skipped_drives.clone();
            let pick = |d: &files::Drive| {
                let space = f("Sug_DriveFree", &[("free", &format_bytes(d.free)), ("total", &format_bytes(d.total))]);
                let name = format!("{} {}", dashboard::drive_name(d), d.label);
                DrivePick { text: format!("{} · {space}", name.trim_end()).into(), on: !contains_ci(&skipped, dashboard::drive_name(d)) }
            };
            me.ctx.win().global::<Suggest>().set_drives(slint::ModelRc::new(VecModel::from_iter(v.iter().map(pick))));
            *me.drives.borrow_mut() = v.iter().map(|d| dashboard::drive_name(d).to_string()).collect();
        });
    }

    fn pick_drive(&self, i: usize, on: bool) {
        let Some(name) = self.drives.borrow().get(i).cloned() else { return };
        let model = self.ctx.win().global::<Suggest>().get_drives();
        if let Some(row) = model.row_data(i) {
            model.set_row_data(i, DrivePick { on, ..row });
        }
        self.ctx.save(|c| {
            let v = &mut c.cleanup.suggestion_skipped_drives;
            v.retain(|d| !eq_ci(d, &name));
            if !on {
                v.push(name);
            }
        });
    }

    fn scan(self: &Rc<Self>) {
        if self.ctx.busy(TAB) {
            return;
        }
        let win = self.ctx.win();
        let roots = lines(&win.global::<Suggest>().get_roots());
        self.ctx.save(|c| c.cleanup.suggestion_roots = roots.clone());
        let config = self.ctx.host.config();
        let (mut opt, skipped, moved) = (config.cleanup.suggestions.clone(), config.cleanup.suggestion_skipped_drives.clone(), config.relocation.default_target_root.clone());
        opt.last_access_reliable = sys::last_access_reliable();
        win.global::<Suggest>().set_last_access_off(!opt.last_access_reliable);
        let ct = Cancel::default();
        *self.running.borrow_mut() = Some(ct.clone());
        win.global::<Suggest>().set_scanning(true);
        let (me, stop) = (self.clone(), ct.clone());
        let job = move |host: &Host| {
            sys::calm_thread();
            let last = StdCell::new(Instant::now() - Duration::from_secs(1));
            let progress = |p: &str| {
                if last.get().elapsed().as_millis() > 200 {
                    last.set(Instant::now());
                    let s = f("Sug_Scanning", &[("path", &p)]);
                    on_ui(move || with_ui(|u| u.ctx.status(TAB, s)));
                }
            };
            let drives = files::data_drives().into_iter().filter(|d| !contains_ci(&skipped, dashboard::drive_name(d))).map(|d| d.root).collect();
            // Data app đã chuyển sang ổ khác vẫn đang được app dùng. Đích chuyển là cả ổ thì chỉ giữ các thư mục đã chuyển.
            let mut keep: Vec<String> = host.db.active_relocations().unwrap_or_default().into_iter().flat_map(|r| [r.target, r.backup]).collect();
            keep.push(moved);
            let scope = Scope { folders: roots.iter().map(|r| expand_env(r)).collect(), drives, keep };
            suggestions::scan(&scope, &opt, now(), &progress, &ct)
        };
        self.ctx.run(TAB, job, move |found| {
            *me.running.borrow_mut() = None;
            me.ctx.win().global::<Suggest>().set_scanning(false);
            let status = f(if stop.is_set() { "Sug_Stopped" } else { "Sug_Found" }, &[("count", &number(found.len() as i64)), ("size", &format_bytes(found.iter().map(|s| s.size).sum()))]);
            me.items.borrow_mut().all = found.into_iter().take(5000).map(|s| (s, false)).collect();
            me.arrange();
            status
        });
    }

    fn recycle(self: &Rc<Self>) {
        let (n, size) = self.selected();
        if n == 0 || self.ctx.busy(TAB) || !self.ctx.confirm(&f("Sug_ConfirmRecycle", &[("count", &number(n)), ("size", &format_bytes(size))])) {
            return;
        }
        let paths: Vec<String> = self.items.borrow().all.iter().filter(|x| x.1).map(|x| x.0.path.clone()).collect();
        let job = move |_: &Host| {
            let ok = |p: &String| files::Shell.recycle(p).inspect_err(|e| log::error("recycle", format!("{p}: {e}"))).is_ok();
            CiSet::new(paths.into_iter().filter(ok))
        };
        let me = self.clone();
        self.ctx.run(TAB, job, move |done| {
            let size: i64 = me.items.borrow().all.iter().filter(|x| done.contains(&x.0.path)).map(|x| x.0.size).sum();
            me.items.borrow_mut().all.retain(|x| !done.contains(&x.0.path));
            me.arrange();
            f("Sug_Recycled", &[("count", &number(done.len() as i64)), ("size", &format_bytes(size))])
        });
    }
}

impl Page for Rc<SuggestionsTab> {
    fn show(&self) {
        self.load_drives();
    }
    fn relabel(&self) {
        self.labels();
        self.load_drives();
    }
}
