//! Tổng quan: ổ đĩa, đã dọn bao nhiêu, dùng app nào nhiều nhất hôm nay, việc nên làm.
use super::*;
use crate::bridge::service;
use mw_core::cleanup::{RuleRisk, RuleScope};
use mw_core::ipc::{CleanupDone, RunCleanup, cmd as ipc_cmd};
use mw_core::relocation::{self, RelocationHealth, RelocationRecord, RelocationState};
use mw_core::storage::CleanupRun;
use mw_core::usage::AppUsage;
use mw_core::util::*;
use mw_win::files::{self, Drive};
use mw_win::sys;
use std::collections::HashMap;

pub struct Dashboard {
    ctx: Rc<Ctx>,
}

struct Data {
    drives: Vec<Drive>,
    freed: i64,
    last: Option<CleanupRun>,
    top: Vec<AppUsage>,
    relocations: Vec<(RelocationRecord, RelocationHealth)>,
    service: bool,
}

/// Mức đầy của ổ: dưới 10% trống là nguy hiểm, dưới 15% là cảnh báo.
pub fn drive_tone(d: &Drive) -> i32 {
    match d.free as f64 / d.total.max(1) as f64 {
        r if r < 0.10 => tone::CRITICAL,
        r if r < 0.15 => tone::WARN,
        _ => tone::ACCENT,
    }
}

/// `C:\` → `C:`
pub fn drive_name(d: &Drive) -> &str {
    d.root.trim_end_matches('\\')
}

fn load(host: &Host) -> Data {
    bridge::tell(cmd::FLUSH_USAGE, ());
    let today = chrono::Local::now().date_naive().and_hms_opt(0, 0, 0).and_then(|d| d.and_local_timezone(chrono::Local).earliest()).map_or_else(now, |d| d.to_utc());
    let relocations = host.db.active_relocations().unwrap_or_default();
    Data {
        drives: files::fixed_drives(),
        freed: host.db.total_freed().unwrap_or(0),
        last: host.db.recent_cleanups(1).unwrap_or_default().pop(),
        top: host.db.top_apps(today, now(), 500, &HashMap::new()).unwrap_or_default(),
        relocations: relocations.into_iter().map(|r| (relocation::check(&files::Junctions, &r), r)).map(|(h, r)| (r, h)).collect(),
        service: bridge::service_ok(ipc_cmd::PING, ()).ok,
    }
}

impl Dashboard {
    pub fn new(ctx: Rc<Ctx>) -> Rc<Self> {
        let me = Rc::new(Dashboard { ctx });
        let win = me.ctx.win();
        let g = win.global::<Dash>();
        let a = me.clone();
        g.on_refresh(move || a.show());
        let a = me.clone();
        g.on_clean(move || a.clean());
        me
    }

    fn fill(&self, d: Data) {
        let win = self.ctx.win();
        let g = win.global::<Dash>();
        let row = |d: &Drive| DriveRow {
            name: drive_name(d).into(),
            label: d.label.clone().into(),
            free: format_bytes(d.free).into(),
            total: format_bytes(d.total).into(),
            used: (1.0 - d.free as f64 / d.total.max(1) as f64) as f32,
            tone: drive_tone(d),
        };
        let (system, other): (Vec<&Drive>, Vec<&Drive>) = d.drives.iter().partition(|x| same_path(&x.root, sys::system_drive()));
        g.set_system(system.first().map(|d| row(d)).unwrap_or_default());
        g.set_drives(list(other.into_iter().map(row).collect()));
        let none = || t("Dash_NoData");
        g.set_freed(if d.freed > 0 { format_bytes(d.freed) } else { none() }.into());
        let local = |u: mw_core::Utc| u.with_timezone(&chrono::Local).format("%d/%m %H:%M").to_string();
        g.set_last(d.last.as_ref().map_or_else(|| t("Dash_Never"), |r| local(r.finished)).into());
        g.set_last_detail(d.last.as_ref().map(|r| f("Dash_LastFreed", &[("size", &format_bytes(r.freed))])).unwrap_or_default().into());
        let active: f64 = d.top.iter().map(|a| a.seconds).sum();
        g.set_active(if active > 0.0 { mw_core::i18n::duration(active) } else { none() }.into());
        let max = d.top.first().map_or(1.0, |a| a.seconds.max(1.0));
        g.set_top(list(d.top.iter().take(6).map(|a| TopApp { name: a.name().into(), time: mw_core::i18n::duration(a.seconds).into(), ratio: (a.seconds / max) as f32 }).collect()));
        g.set_notes(list(self.notes(&d, system.first().copied())));
        self.ctx.service(d.service);
    }

    /// "Việc nên làm": chỉ dựa trên số liệu thật, không có thì báo mọi thứ ổn.
    fn notes(&self, d: &Data, system: Option<&Drive>) -> Vec<Note> {
        let note = |icon: &str, tone: i32, text: String, action: &str, tab: &str| Note { icon: icon.into(), tone, text: text.into(), action: if action.is_empty() { "".into() } else { t(action).into() }, tab: tab.into() };
        let mut v = vec![];
        if let Some(s) = system.filter(|s| drive_tone(s) != tone::ACCENT) {
            v.push(note(icons::WARNING, drive_tone(s), f("Act_DiskLow", &[("drive", &drive_name(s)), ("free", &format_bytes(s.free))]), "Act_Scan", "cleanup"));
        }
        use RelocationHealth::*;
        let broken = d.relocations.iter().filter(|r| matches!(r.1, TargetMissing | LinkMissing | LinkWrongTarget)).count();
        if broken > 0 {
            v.push(note(icons::ERROR_CIRCLE, tone::CRITICAL, f("Act_RelocBroken", &[("count", &broken)]), "Act_View", "relocation"));
        }
        if !d.service && !self.ctx.host.portable {
            v.push(note(icons::WARNING, tone::WARN, t("Act_ServiceMissing"), "", ""));
        }
        let keep = self.ctx.host.config().relocation.backup_keep_days as i64;
        let due: Vec<_> = d.relocations.iter().filter(|(r, _)| r.state == RelocationState::Completed && (now() - r.updated).num_days() >= keep).collect();
        if !due.is_empty() {
            let size = format_bytes(due.iter().map(|x| x.0.bytes).sum());
            v.push(note(icons::DELETE, tone::NORMAL, f("Act_BackupDue", &[("count", &due.len()), ("size", &size)]), "Act_View", "relocation"));
        }
        let days = d.last.as_ref().map(|r| (now() - r.finished).num_days());
        match days {
            None => v.push(note(icons::INFO, tone::NORMAL, t("Act_NeverCleaned"), "Act_Scan", "cleanup")),
            Some(n) if n > 30 => v.push(note(icons::INFO, tone::NORMAL, f("Act_CleanOld", &[("days", &n)]), "Act_Scan", "cleanup")),
            _ => {}
        }
        if v.is_empty() {
            v.push(note(icons::CHECKMARK_CIRCLE, tone::GOOD, t("Act_AllGood"), "", ""));
        }
        v
    }

    /// Dọn nhanh: luật người dùng đang bật và luật hệ thống mặc định qua dịch vụ nền.
    pub fn clean(self: &Rc<Self>) {
        let me = self.clone();
        let job = |host: &Host| {
            let ct = Cancel::default();
            let plan = mw_core::cleanup::plan(&host.auto_rules(), now(), &files::Shell, &ct);
            let r = host.clean(&plan, "manual", &ct);
            let ids = host.rules().into_iter().filter(|r| r.scope == RuleScope::System && r.enabled_by_default && r.risk != RuleRisk::Review).map(|r| r.id).collect();
            let system: Result<CleanupDone, String> = service(ipc_cmd::RUN_SYSTEM_CLEANUP, RunCleanup { rule_ids: ids });
            (r, system)
        };
        self.ctx.run(0, job, move |(r, system)| {
            me.show();
            let s = system.as_ref().ok();
            let sum = |a: i64, b: Option<i64>| a + b.unwrap_or(0);
            let (freed, deleted, failed) = (sum(r.freed, s.map(|s| s.freed_bytes)), sum(r.deleted as i64, s.map(|s| s.deleted as i64)), sum(r.failed as i64, s.map(|s| s.failed as i64)));
            let text = f("Clean_Result", &[("size", &format_bytes(freed)), ("deleted", &deleted), ("failed", &failed)]);
            if system.is_ok() { text } else { format!("{text} {}", t("Clean_SystemNeedsService")) }
        });
    }
}

impl Page for Rc<Dashboard> {
    fn show(&self) {
        let (host, me) = (self.ctx.host.clone(), self.clone());
        work(move || load(&host), move |d| me.fill(d));
    }
    fn relabel(&self) {
        self.show();
    }
}
