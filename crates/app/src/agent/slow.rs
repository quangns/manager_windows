//! Luồng chậm: dọn rác theo lịch, tìm tiến trình sót, kiểm tra thư mục đã chuyển, xoá thống kê cũ.
use super::Agent;
use crate::host::describe;
use mw_core::i18n::{f, t};
use mw_core::leftovers::{self, reason};
use mw_core::log;
use mw_core::relocation::{self, RelocationHealth, RelocationState};
use mw_core::util::*;
use mw_core::cleanup;
use mw_win::{files, process, sys};
use std::collections::HashSet;
use std::time::{Duration, Instant};

pub fn run(a: &Agent) {
    let start = Instant::now();
    let secs = Duration::from_secs;
    // Tìm tiến trình sót lần đầu sau 1 giờ: đủ thời gian ghi nhận cửa sổ của các app.
    let mut due = [start + secs(20), start + secs(5), start + secs(900), start + secs(3600), start + secs(30), start + secs(60)];
    let mut last_notify: Option<Instant> = None;
    let mut told = HashSet::new();
    while !a.stop.is_set() {
        let now = Instant::now();
        let mut ready = |i: usize, gap: u64| {
            let r = now >= due[i];
            if r {
                due[i] = now + secs(gap);
            }
            r
        };
        if ready(0, 300) {
            clean_if_due(a);
        }
        if ready(1, 60) {
            let t = mw_core::util::now();
            a.last_window.lock().unwrap().extend(process::windowed_names().into_iter().map(|n| (n, t)));
        }
        if ready(2, 900) {
            auto_stop(a);
        }
        if ready(3, 3600) {
            find_leftovers(a, &mut last_notify);
        }
        if ready(4, 3600) {
            check_relocations(a, &mut told);
        }
        if ready(5, 86_400) {
            let days = a.host.config().usage.retention_days.max(7) as i64;
            if let Err(e) = a.host.db.purge_usage(mw_core::util::now() - chrono::Duration::days(days)) {
                log::error("usage", e);
            }
        }
        a.sleep_until(*due.iter().min().unwrap());
    }
}

fn clean_if_due(a: &Agent) {
    let c = a.host.config();
    let t = chrono::Local::now().naive_local();
    if !c.cleanup.schedule.is_due(c.cleanup.last_run_local, t, sys::idle_seconds() / 60.0, sys::on_battery()) {
        return;
    }
    let plan = cleanup::plan(&a.host.auto_rules(), now(), &files::Shell, &a.stop);
    let r = a.host.clean(&plan, "schedule", &a.stop);
    if a.stop.is_set() {
        return;
    }
    let _ = a.host.update(|c| c.cleanup.last_run_local = Some(t));
    if r.freed > 0 {
        a.notify(f("Clean_Result", &[("size", &format_bytes(r.freed)), ("deleted", &r.deleted), ("failed", &r.failed)]), "cleanup");
    }
}

/// Tự dừng theo tuỳ chọn. Chỉ dừng tiến trình cùng quyền người dùng (không nhờ dịch vụ nền dừng app chạy quyền Admin).
fn auto_stop(a: &Agent) {
    let cfg = a.host.config();
    let opt = &cfg.leftovers;
    if !opt.auto_stop_idle && !opt.auto_stop_closed {
        return;
    }
    let groups = a.leftovers();
    let (mut ok, mut failed, mut freed, mut stopped) = (0, 0, 0, vec![]);
    for g in leftovers::auto_stop_targets(&groups, opt, &a.host.never_stop()) {
        let done = g.pids.iter().filter(|p| process::kill(**p).is_ok()).count();
        ok += done;
        failed += g.pids.len() - done;
        if done > 0 {
            freed += g.ram;
            stopped.push(describe(&g.name, g.path.as_deref()));
        }
    }
    if !stopped.is_empty() {
        let apps = stopped.join(", ");
        log::info("leftovers", format!("tự dừng {apps}: {ok} tiến trình, lỗi {failed}"));
        a.notify(f("Left_AutoStopped", &[("apps", &apps), ("ram", &format_bytes(freed))]), "processes");
    }
}

/// Báo khi có app treo hoặc tiến trình sót giữ nhiều RAM, tối đa 6 giờ một lần.
fn find_leftovers(a: &Agent, last: &mut Option<Instant>) {
    let cfg = a.host.config();
    if !cfg.leftovers.notify || last.is_some_and(|t| t.elapsed() < Duration::from_secs(6 * 3600)) {
        return;
    }
    let groups = a.leftovers();
    let ram: i64 = groups.iter().map(|g| g.ram).sum();
    if groups.iter().all(|g| g.reasons & reason::NOT_RESPONDING == 0) && ram < (cfg.leftovers.notify_ram_mb as i64) << 20 {
        return;
    }
    *last = Some(Instant::now());
    let msg = f("Left_Notify", &[("count", &groups.len()), ("ram", &format_bytes(ram))]);
    log::info("leftovers", &msg);
    a.notify(msg, "leftovers");
}

/// Thư mục đã chuyển còn trỏ đúng không, và nhắc xoá bản backup khi đã quá hạn giữ. Mỗi vấn đề chỉ nhắc một lần.
fn check_relocations(a: &Agent, told: &mut HashSet<String>) {
    let keep = a.host.config().relocation.backup_keep_days;
    for r in a.host.db.active_relocations().unwrap_or_default() {
        let h = relocation::check(&files::Junctions, &r);
        let broken = matches!(h, RelocationHealth::TargetMissing | RelocationHealth::LinkMissing | RelocationHealth::LinkWrongTarget);
        let due = r.state == RelocationState::Completed && (now() - r.updated).num_days() >= keep as i64;
        if !(broken || due) || !told.insert(format!("{}:{h:?}:{:?}", r.id, r.state)) {
            continue;
        }
        let msg = if broken {
            f("Reloc_HealthIssue", &[("path", &r.source), ("problem", &t(&format!("Health_{h:?}")))])
        } else {
            f("Reloc_BackupDue", &[("path", &r.backup), ("days", &keep)])
        };
        a.notify(msg, "relocation");
    }
}
