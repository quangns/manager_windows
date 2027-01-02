//! Chuyển data app: dò thư mục lớn, chuyển sang ổ khác, hoàn tác, xoá bản dự phòng.
use super::*;
use crate::mover::{self, Failure};
use mw_core::i18n::lang;
use mw_core::relocation::*;
use mw_core::util::*;
use mw_win::{files, sys};

const TAB: usize = 5;

type Records = Vec<(RelocationRecord, RelocationHealth)>;

pub struct RelocationTab {
    ctx: Rc<Ctx>,
    folders: Grid,
    records: Grid,
    found: RefCell<Vec<DetectedFolder>>,
    history: RefCell<Records>,
    selected: StdCell<usize>,
}

fn is_manual(d: &DetectedFolder) -> bool {
    d.profile.as_ref().is_some_and(|p| p.method == RelocationMethod::Manual)
}

fn history(host: &Host) -> Records {
    let v = host.db.recent_relocations().unwrap_or_default();
    v.into_iter().map(|r| (relocation_check(&r), r)).map(|(h, r)| (r, h)).collect()
}

fn relocation_check(r: &RelocationRecord) -> RelocationHealth {
    mw_core::relocation::check(&files::Junctions, r)
}

impl RelocationTab {
    pub fn new(ctx: Rc<Ctx>) -> Rc<Self> {
        let me = Rc::new(RelocationTab {
            ctx,
            folders: Grid::new(vec![fixed("Col_App", 170.0), flex("Col_Path", 1.0), fixed("Col_Size", 90.0).right(), fixed("Col_Status", 200.0), fixed("", 70.0)], (9, false)),
            records: Grid::new(vec![flex("Reloc_Paths", 1.0), fixed("Col_Size", 80.0).right(), fixed("Col_State", 150.0), fixed("Col_Health", 130.0), fixed("", 170.0)], (9, false)),
            found: Default::default(),
            history: Default::default(),
            selected: StdCell::new(usize::MAX),
        });
        let win = me.ctx.win();
        let g = win.global::<Reloc>();
        g.set_target(me.ctx.host.config().relocation.default_target_root.as_str().into());
        me.labels();
        let a = me.clone();
        g.on_browse(move || {
            let win = a.ctx.win();
            let g = win.global::<Reloc>();
            if let Some(p) = a.ctx.dialog(|h| files::pick_folder(h, &g.get_target())) {
                g.set_target(p.into());
            }
        });
        let a = me.clone();
        g.on_detect(move || {
            a.save_target();
            a.detect(None);
        });
        let a = me.clone();
        g.on_select(move |i| {
            a.selected.set(i as usize);
            a.fill();
        });
        let a = me.clone();
        g.on_relocate(move |i| a.relocate(i as usize));
        let a = me.clone();
        g.on_record(move |i, k| a.record(i as usize, k));
        me
    }

    fn labels(&self) {
        let win = self.ctx.win();
        let g = win.global::<Reloc>();
        g.set_folders(self.folders.data());
        g.set_records(self.records.data());
        self.fill();
    }

    fn fill(&self) {
        let found = self.found.borrow();
        let line = |(i, d): (usize, &DetectedFolder)| {
            let status = match &d.link_target {
                Some(to) => badge(t("Reloc_Moved"), tone::GOOD, icons::CHECKMARK).tip(f("Reloc_Linked", &[("target", to)])),
                None if is_manual(d) => badge(t("Reloc_Manual"), tone::NORMAL, icons::INFO),
                None => txt(""),
            };
            let can_move = d.link_target.is_none() && !is_manual(d);
            let name = d.profile.as_ref().map_or_else(|| t("Reloc_Unknown"), |p| p.name.clone());
            let cells = vec![txt(name), txt(d.path.as_str()).tip(d.path.as_str()), num(format_bytes(d.bytes)), status, links(&[&if can_move { t("Reloc_Move") } else { String::new() }])];
            Line { selected: i == self.selected.get(), ..cells.into() }
        };
        self.folders.set(found.iter().enumerate().map(line).collect());
        let note = found.get(self.selected.get()).and_then(|d| d.profile.as_ref()).map(|p| p.note(lang()).to_string()).unwrap_or_default();
        self.ctx.win().global::<Reloc>().set_note(note.into());

        let record = |(r, h): &(RelocationRecord, RelocationHealth)| -> Line {
            use RelocationState::*;
            let health = t(&format!("Health_{h:?}"));
            let health = match h {
                RelocationHealth::NotApplicable => txt(""),
                RelocationHealth::Healthy => badge(health, tone::GOOD, icons::CHECKMARK),
                _ => badge(health, tone::CRITICAL, icons::ERROR_CIRCLE),
            };
            let on = |yes: bool, key: &str| if yes { t(key) } else { String::new() };
            let state = txt(t(&format!("State_{}", r.state.name()))).tone(if r.state == Failed { tone::CRITICAL } else { tone::NORMAL });
            vec![
                txt(r.source.as_str()).sub(format!("→ {}", r.target)).tip(format!("{}\n→ {}", r.source, r.target)),
                num(format_bytes(r.bytes)),
                state.sub(r.updated.with_timezone(&chrono::Local).format("%d/%m/%Y %H:%M").to_string()).tip(r.error.clone().unwrap_or_default()),
                health,
                links(&[&on(r.state == Failed, "Reloc_Resume"), &on(r.state != RolledBack, "Reloc_Rollback"), &on(r.state == Completed && *h == RelocationHealth::Healthy, "Reloc_DeleteBackup")]),
            ]
            .into()
        };
        self.records.set(self.history.borrow().iter().map(record).collect());
    }

    fn save_target(&self) {
        let root = self.ctx.win().global::<Reloc>().get_target().trim().to_string();
        if self.ctx.host.config().relocation.default_target_root != root {
            self.ctx.save(|c| c.relocation.default_target_root = root);
        }
    }

    /// Dò các thư mục (phải cộng dung lượng cả AppData nên lâu). `after`: câu báo kết quả việc vừa làm, giữ lại sau khi dò.
    fn detect(self: &Rc<Self>, after: Option<String>) {
        let me = self.clone();
        let job = |host: &Host| {
            sys::calm_thread();
            mover::detect(host)
        };
        self.ctx.run(TAB, job, move |found| {
            let size = found.iter().filter(|d| d.link_target.is_none()).map(|d| d.bytes).sum();
            let text = f("Reloc_DetectResult", &[("count", &found.len()), ("size", &format_bytes(size))]);
            *me.found.borrow_mut() = found;
            me.selected.set(usize::MAX);
            me.fill();
            after.unwrap_or(text)
        });
    }

    /// Làm một việc, báo kết quả ngay rồi mới dò lại các thư mục. `job` trả câu trạng thái, lỗi thì hiện thêm hộp thoại.
    fn act(self: &Rc<Self>, job: impl FnOnce(&Host) -> Result<String, String> + Send + 'static, done: impl FnOnce(String) -> String + 'static) {
        let me = self.clone();
        let all = move |host: &Host| {
            let r = job(host);
            (r, history(host))
        };
        self.ctx.run(TAB, all, move |(r, records)| {
            *me.history.borrow_mut() = records;
            me.fill();
            let s = match r {
                Ok(s) => done(s),
                Err(e) => {
                    me.ctx.info(&e);
                    e
                }
            };
            me.detect(Some(s.clone()));
            s
        });
    }

    /// App đang mở thì hỏi trước khi đóng. None = người dùng không đồng ý.
    fn apps_to_close(&self, names: &[String]) -> Option<Vec<String>> {
        if names.is_empty() || mover::running(names).is_empty() {
            return Some(vec![]);
        }
        self.ctx.confirm(&f("Reloc_AppsRunning", &[("apps", &names.join(", "))])).then(|| names.to_vec())
    }

    fn relocate(self: &Rc<Self>, i: usize) {
        let Some(d) = self.found.borrow().get(i).cloned() else { return };
        if self.ctx.busy(TAB) || d.link_target.is_some() || is_manual(&d) {
            return;
        }
        self.save_target();
        let root = self.ctx.host.config().relocation.default_target_root.clone();
        let names = d.profile.as_ref().map(|p| p.process_names.clone()).unwrap_or_default();
        let apps = if names.is_empty() { "-".into() } else { names.join(", ") };
        let ask = f("Reloc_ConfirmMove", &[("path", &d.path), ("size", &format_bytes(d.bytes)), ("target", &mover::user_root(&root)), ("apps", &apps)]);
        if !self.ctx.confirm(&ask) {
            return;
        }
        let Some(close) = self.apps_to_close(&names) else { return };
        let done = f("Reloc_Done", &[("path", &d.path)]);
        let job = move |host: &Host| {
            close_apps(&close)?;
            mover::relocate(host, &d, &root).map_err(|e| match e {
                Failure::Precheck(p) => p.iter().map(|p| t(&format!("Problem_{p:?}"))).collect::<Vec<_>>().join(" "),
                Failure::Other(e) => {
                    log::error("relocation", &e);
                    f("Reloc_Failed", &[("error", &e)])
                }
            })?;
            Ok(done)
        };
        let me = self.clone();
        self.act(job, move |s| {
            me.ctx.info(&format!("{s}\n\n{}", t("Reloc_DoneHint")));
            s
        });
        self.ctx.status(TAB, t("Reloc_Copying"));
    }

    fn record(self: &Rc<Self>, i: usize, action: i32) {
        let Some((mut r, _)) = self.history.borrow().get(i).cloned() else { return };
        if self.ctx.busy(TAB) {
            return;
        }
        let ask = match action {
            1 => f("Reloc_ConfirmRollback", &[("path", &r.source)]),
            2 => f("Reloc_ConfirmDeleteBackup", &[("path", &r.backup)]),
            _ => String::new(),
        };
        if !ask.is_empty() && !self.ctx.confirm(&ask) {
            return;
        }
        let names = self.ctx.host.profiles().into_iter().find(|p| Some(&p.id) == r.app_id.as_ref()).map(|p| p.process_names).unwrap_or_default();
        let Some(close) = (if action == 2 { Some(vec![]) } else { self.apps_to_close(&names) }) else { return };
        let job = move |host: &Host| {
            close_apps(&close)?;
            let (result, key) = match action {
                0 => (mover::resume(host, &mut r), "Reloc_Done"),
                1 => (mover::rollback(host, &mut r), "Reloc_RolledBack"),
                _ => (mover::delete_backup(host, &mut r), "Done"),
            };
            result.map(|()| f(key, &[("path", &r.source)])).map_err(|e| {
                log::error("relocation", format!("{}: {e}", r.source));
                error_text(e)
            })
        };
        self.act(job, |s| s);
    }
}

fn close_apps(names: &[String]) -> Result<(), String> {
    if names.is_empty() || mover::close_all(names, Duration::from_secs(15)) {
        return Ok(());
    }
    Err(f("Reloc_CloseFailed", &[("apps", &names.join(", "))]))
}

impl Page for Rc<RelocationTab> {
    fn show(&self) {
        let (host, me) = (self.ctx.host.clone(), self.clone());
        work(move || history(&host), move |v| {
            *me.history.borrow_mut() = v;
            me.fill();
        });
    }
    fn relabel(&self) {
        self.labels();
    }
}
