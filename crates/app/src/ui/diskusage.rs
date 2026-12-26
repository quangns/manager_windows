//! Dung lượng ổ: quét ổ/thư mục, cây thư mục xếp từ lớn đến bé và danh sách file lớn nhất.
use super::*;
use crate::texts::number;
use mw_core::cleanup::Deleter;
use mw_core::disk_usage::{BigFile, DiskUsage, Scanner, list_files};
use mw_core::i18n::duration;
use mw_core::util::*;
use mw_win::{files, sys};

const TAB: usize = 4;
/// Số file tối đa hiện khi mở một thư mục; phần còn lại gộp một dòng.
const FILES_PER_FOLDER: usize = 200;
const TOP_FILES: usize = 500;

#[derive(Clone)]
enum Kind {
    Dir { open: bool },
    File(BigFile),
    /// (số file, dung lượng) của các file nhỏ còn lại.
    More(usize, i64),
}

/// Một dòng của cây: cây được trải phẳng, thụt lề theo độ sâu.
#[derive(Clone)]
struct Item {
    /// Vị trí của thư mục (với file: của thư mục chứa nó) theo dãy chỉ số từ gốc.
    path: Vec<usize>,
    kind: Kind,
}

impl Item {
    fn is_dir(&self) -> bool {
        matches!(self.kind, Kind::Dir { .. })
    }
    fn depth(&self) -> usize {
        self.path.len() + !self.is_dir() as usize
    }
    fn size(&self, u: &DiskUsage) -> i64 {
        match &self.kind {
            Kind::Dir { .. } => u.root.at(&self.path).map_or(0, |n| n.size),
            Kind::File(f) => f.size,
            Kind::More(_, size) => *size,
        }
    }
    fn full_path(&self, u: &DiskUsage) -> String {
        match &self.kind {
            Kind::File(f) => f.path.clone(),
            _ => u.full_path(&self.path),
        }
    }
}

#[derive(Default)]
struct Scan {
    usage: DiskUsage,
    items: Vec<Item>,
}

impl Scan {
    fn tree_line(&self, i: usize) -> Line {
        let Some(it) = self.items.get(i) else { return vec![].into() };
        let u = &self.usage;
        let node_at = u.root.at(&it.path);
        let size = it.size(u);
        // Tỉ lệ so với thư mục cha.
        let ratio = match &it.kind {
            Kind::Dir { .. } if it.path.is_empty() => 1.0,
            Kind::Dir { .. } => size as f64 / u.root.at(&it.path[..it.path.len() - 1]).map_or(1, |p| p.size.max(1)) as f64,
            _ => size as f64 / node_at.map_or(1, |p| p.size.max(1)) as f64,
        };
        let date = |s: i64| if s > 0 { from_unix(s).with_timezone(&chrono::Local).format("%d/%m/%Y").to_string() } else { String::new() };
        let (name, counts, modified) = match &it.kind {
            Kind::Dir { open } => {
                let Some(n) = node_at else { return vec![].into() };
                let can_open = !n.is_link && (!n.children.is_empty() || n.direct_files > 0);
                let arrow = if !can_open { "" } else if *open { icons::CHEVRON_DOWN } else { icons::CHEVRON_RIGHT };
                let (icon, note) = if n.is_link { (icons::LINK, t("Disk_Link")) } else if n.denied { (icons::LOCK_CLOSED, t("Disk_Denied")) } else { (icons::FOLDER, String::new()) };
                let name: &str = if it.path.is_empty() { &u.root_path } else { &n.name };
                (node(it.depth(), arrow, icon, tone::ACCENT, name).sub(note), (number(n.file_count as i64), number(n.dir_count as i64)), date(n.modified))
            }
            Kind::File(f) => (node(it.depth(), "", icons::DOCUMENT, tone::MUTED, file_name(&f.path)), Default::default(), date(f.modified.timestamp())),
            Kind::More(n, _) => (node(it.depth(), "", icons::MORE_HORIZONTAL, tone::MUTED, f("Disk_MoreFiles", &[("count", &number(*n as i64))])), Default::default(), String::new()),
        };
        vec![name, share(ratio, format!("{:.1} %", ratio * 100.0)), num(format_bytes(size)), num(counts.0).tone(tone::MUTED), num(counts.1).tone(tone::MUTED), num(modified).tone(tone::MUTED)].into()
    }

    fn top_line(&self, i: usize) -> Line {
        let v = &self.usage.top_files;
        let Some(f) = v.get(i) else { return vec![].into() };
        let modified = f.modified.with_timezone(&chrono::Local).format("%d/%m/%Y").to_string();
        let name = txt(file_name(&f.path)).sub(parent(&f.path).unwrap_or_default()).tip(f.path.as_str());
        vec![name, share(f.size as f64 / v[0].size.max(1) as f64, format_bytes(f.size)), num(modified).tone(tone::MUTED), links(&[&t("Sug_OpenFolder")])].into()
    }

    fn open(&mut self, i: usize) {
        let Some(Item { path, kind: Kind::Dir { open: open @ false } }) = self.items.get_mut(i) else { return };
        *open = true;
        let path = path.clone();
        let Some(n) = self.usage.root.at(&path) else { return };
        let mut v: Vec<Item> = (0..n.children.len()).map(|c| Item { path: path.iter().copied().chain([c]).collect(), kind: Kind::Dir { open: false } }).collect();
        let mut more = None;
        if n.direct_files > 0 {
            let mut files = list_files(&self.usage.full_path(&path));
            let rest = files.split_off(files.len().min(FILES_PER_FOLDER));
            v.extend(files.into_iter().map(|f| Item { path: path.clone(), kind: Kind::File(f) }));
            if !rest.is_empty() {
                more = Some(Item { path: path.clone(), kind: Kind::More(rest.len(), rest.iter().map(|f| f.size).sum()) });
            }
        }
        // Thư mục và file trộn chung, lớn đến bé; dòng "còn N file nhỏ" luôn ở cuối.
        v.sort_by_key(|x| std::cmp::Reverse(x.size(&self.usage)));
        self.items.splice(i + 1..i + 1, v.into_iter().chain(more));
    }

    fn close(&mut self, i: usize) {
        let Some(Item { path, kind: Kind::Dir { open } }) = self.items.get_mut(i) else { return };
        *open = false;
        let path = path.clone();
        let inside = |x: &Item| x.path.starts_with(&path) && (x.path.len() > path.len() || !x.is_dir());
        let end = i + 1 + self.items[i + 1..].iter().take_while(|x| inside(x)).count();
        self.items.drain(i + 1..end);
    }

    /// Gỡ mục vừa xoá khỏi cây và danh sách file lớn, trừ dung lượng lên tới gốc.
    fn forget(&mut self, item: Option<usize>, path: &str, size: i64) {
        let item = item.or_else(|| self.items.iter().position(|x| matches!(&x.kind, Kind::File(f) if same_path(&f.path, path))));
        if let Some(i) = item.filter(|i| self.items[*i].is_dir()) {
            self.close(i);
            let gone = self.items.remove(i).path;
            self.usage.root.remove(&gone);
            // Các thư mục anh em phía sau dồn lên một chỗ.
            let Some((last, up)) = gone.split_last() else { return };
            for x in self.items.iter_mut().filter(|x| x.path.len() > up.len() && x.path.starts_with(up) && x.path[up.len()] > *last) {
                x.path[up.len()] -= 1;
            }
            self.usage.top_files.retain(|f| !is_under(&f.path, path));
        } else {
            let dir = item.map(|i| self.items.remove(i).path).or_else(|| self.find(&parent(path)?));
            if let Some(dir) = dir {
                self.usage.root.remove_file(&dir, size);
            }
            self.usage.top_files.retain(|f| !same_path(&f.path, path));
        }
    }

    fn find(&self, dir: &str) -> Option<Vec<usize>> {
        let (mut path, mut at, mut n) = (vec![], self.usage.root_path.clone(), &self.usage.root);
        while !same_path(&at, dir) {
            let i = n.children.iter().position(|c| is_under(dir, &join(&at, &c.name)))?;
            n = &n.children[i];
            at = join(&at, &n.name);
            path.push(i);
        }
        Some(path)
    }
}

pub struct DiskTab {
    ctx: Rc<Ctx>,
    scan: Rc<RefCell<Scan>>,
    tree: Grid,
    tree_rows: Rc<Big>,
    top: Grid,
    top_rows: Rc<Big>,
    roots: RefCell<Vec<String>>,
    running: RefCell<Option<Cancel>>,
    timer: Timer,
}

impl DiskTab {
    pub fn new(ctx: Rc<Ctx>) -> Rc<Self> {
        let scan = Rc::new(RefCell::new(Scan::default()));
        let (a, b) = (scan.clone(), scan.clone());
        let me = Rc::new(DiskTab {
            ctx,
            scan,
            tree: Grid::new(vec![flex("Disk_ColName", 1.0), fixed("Disk_ColShare", 170.0), fixed("Col_Size", 90.0).right(), fixed("Disk_Files", 80.0).right(), fixed("Disk_Dirs", 80.0).right(), fixed("Disk_ColModified", 86.0).right()], (9, false)),
            tree_rows: Big::new(move |i| a.borrow().tree_line(i)),
            top: Grid::new(vec![flex("Disk_ColName", 1.0), fixed("Col_Size", 200.0), fixed("Disk_ColModified", 86.0).right(), fixed("", 100.0)], (9, false)),
            top_rows: Big::new(move |i| b.borrow().top_line(i)),
            roots: Default::default(),
            running: Default::default(),
            timer: Default::default(),
        });
        let win = me.ctx.win();
        let g = win.global::<DiskUse>();
        g.set_path(format!("{}\\", sys::system_drive().trim_end_matches('\\')).into());
        me.labels();
        let a = me.clone();
        g.on_pick_drive(move |i| {
            a.roots.borrow().get(i as usize).inspect(|r| a.ctx.win().global::<DiskUse>().set_path(r.as_str().into()));
        });
        let a = me.clone();
        g.on_browse(move || {
            let win = a.ctx.win();
            let g = win.global::<DiskUse>();
            if let Some(p) = files::pick_folder(a.ctx.hwnd(), &g.get_path()) {
                g.set_path(p.into());
            }
        });
        let a = me.clone();
        g.on_scan(move || a.start());
        let a = me.clone();
        g.on_stop(move || _ = a.running.borrow().as_ref().inspect(|c| c.cancel()));
        let a = me.clone();
        g.on_toggle(move |i| a.toggle(i as usize));
        let a = me.clone();
        g.on_act(move |i, k| a.act(i as usize, k));
        me
    }

    fn labels(&self) {
        let win = self.ctx.win();
        let g = win.global::<DiskUse>();
        g.set_tree(self.tree.data_of(self.tree_rows.clone()));
        g.set_top(self.top.data_of(self.top_rows.clone()));
        if g.get_ready() {
            self.totals();
        }
    }

    fn start(self: &Rc<Self>) {
        if self.ctx.busy(TAB) {
            return;
        }
        let win = self.ctx.win();
        let root = expand_env(win.global::<DiskUse>().get_path().trim().trim_matches('"'));
        if !std::path::Path::new(&root).is_dir() {
            return self.ctx.status(TAB, f("Disk_NotFound", &[("path", &root)]));
        }
        let ct = Cancel::default();
        *self.running.borrow_mut() = Some(ct.clone());
        let scanner = Arc::new(Scanner::new(TOP_FILES, ct));
        let (s, me) = (scanner.clone(), self.clone());
        self.ctx.run(TAB, move |_| s.scan(&root), move |u| {
            me.timer.stop();
            *me.running.borrow_mut() = None;
            let status = f(if u.cancelled { "Disk_Stopped" } else { "Disk_Done" }, &[("size", &format_bytes(u.root.size)), ("time", &elapsed(u.seconds))]);
            *me.scan.borrow_mut() = Scan { usage: u, items: vec![Item { path: vec![], kind: Kind::Dir { open: false } }] };
            me.scan.borrow_mut().open(0);
            me.ctx.win().global::<DiskUse>().set_ready(true);
            me.refresh();
            status
        });
        let me = self.clone();
        self.timer.start(TimerMode::Repeated, Duration::from_millis(200), move || {
            let p = scanner.progress();
            me.ctx.status(TAB, f("Disk_Scanning", &[("files", &number(p.files)), ("size", &format_bytes(p.bytes)), ("path", &p.current)]));
        });
    }

    fn refresh(&self) {
        let (items, top) = { let s = self.scan.borrow(); (s.items.len(), s.usage.top_files.len()) };
        self.tree_rows.reset(items);
        self.top_rows.reset(top);
        self.totals();
    }

    fn totals(&self) {
        let win = self.ctx.win();
        let g = win.global::<DiskUse>();
        let s = self.scan.borrow();
        let u = &s.usage;
        g.set_total(format_bytes(u.root.size).into());
        g.set_files(number(u.root.file_count as i64).into());
        g.set_dirs(number(u.root.dir_count as i64).into());
        g.set_elapsed(elapsed(u.seconds).into());
        g.set_errors(if u.errors > 0 { f("Disk_Errors", &[("count", &number(u.errors))]) } else { String::new() }.into());
        // Gốc là cả ổ: hiện phần đã dùng của ổ và phần không quét được.
        let drive = files::drive(&u.root_path).filter(|d| same_path(&d.root, &u.root_path));
        let text = drive.as_ref().map(|d| {
            let used = d.total - d.free;
            f("Disk_DriveUsed", &[("used", &format_bytes(used)), ("total", &format_bytes(d.total)), ("free", &format_bytes(d.free)), ("hidden", &format_bytes((used - u.root.size).max(0)))])
        });
        g.set_drive_ratio(drive.map_or(0.0, |d| 1.0 - d.free as f32 / d.total.max(1) as f32));
        g.set_drive_text(text.unwrap_or_default().into());
    }

    fn toggle(&self, i: usize) {
        let mut s = self.scan.borrow_mut();
        match s.items.get(i).map(|x| &x.kind) {
            Some(Kind::Dir { open: true }) => s.close(i),
            Some(Kind::Dir { open: false }) if s.usage.root.at(&s.items[i].path).is_some_and(|n| !n.is_link) => s.open(i),
            _ => return,
        }
        let n = s.items.len();
        drop(s);
        self.tree_rows.reset(n);
    }

    fn act(self: &Rc<Self>, i: usize, action: i32) {
        let tree = self.ctx.win().global::<DiskUse>().get_view() == 0;
        let s = self.scan.borrow();
        let (path, size, is_dir, fixed) = if tree {
            let Some(x) = s.items.get(i) else { return };
            let link = x.is_dir() && s.usage.root.at(&x.path).is_none_or(|n| n.is_link);
            // Dòng gộp chỉ mở được thư mục chứa nó; junction không xoá (có thể xoá luôn dữ liệu thật).
            (x.full_path(&s.usage), x.size(&s.usage), !matches!(x.kind, Kind::File(_)), link || matches!(x.kind, Kind::More(..)))
        } else {
            let Some(f) = s.usage.top_files.get(i) else { return };
            (f.path.clone(), f.size, false, false)
        };
        drop(s);
        match action {
            0 if is_dir => _ = files::open(&path),
            0 => _ = files::reveal(&path),
            1 => {
                if desktop::copy_text(self.ctx.hwnd(), &path).is_ok() {
                    self.ctx.status(TAB, f("Disk_Copied", &[("path", &path)]));
                }
            }
            3 if is_dir => {
                self.ctx.win().global::<DiskUse>().set_path(path.into());
                self.start();
            }
            2 if self.ctx.busy(TAB) => {}
            2 if fixed || files::is_protected(&path) => self.ctx.status(TAB, f("Disk_Protected", &[("path", &path)])),
            2 => {
                if !self.ctx.confirm(&f("Disk_ConfirmRecycle", &[("path", &path), ("size", &format_bytes(size))])) {
                    return;
                }
                let (me, p) = (self.clone(), path.clone());
                self.ctx.run(TAB, move |_| files::Shell.recycle(&p).map_err(|e| e.to_string()), move |r| match r {
                    Ok(()) => {
                        me.scan.borrow_mut().forget(tree.then_some(i), &path, size);
                        me.refresh();
                        f("Disk_Recycled", &[("path", &path), ("size", &format_bytes(size))])
                    }
                    Err(e) => error_text(e),
                });
            }
            _ => {}
        }
    }
}

fn elapsed(s: f64) -> String {
    if s < 60.0 { format!("{s:.1} s") } else { duration(s) }
}

impl Page for Rc<DiskTab> {
    fn show(&self) {
        let me = self.clone();
        work(files::all_drives, move |v| {
            let win = me.ctx.win();
            let g = win.global::<DiskUse>();
            let label = |d: &files::Drive| format!("{} {} · {} / {}", dashboard::drive_name(d), d.label, format_bytes(d.total - d.free), format_bytes(d.total)).replace("  ", " ");
            let path = g.get_path();
            g.set_drives(strings(v.iter().map(label)));
            g.set_drive(v.iter().position(|d| same_path(&d.root, &path)).map_or(-1, |i| i as i32));
            *me.roots.borrow_mut() = v.into_iter().map(|d| d.root).collect();
        });
    }
    fn relabel(&self) {
        self.labels();
        self.refresh();
    }
}
