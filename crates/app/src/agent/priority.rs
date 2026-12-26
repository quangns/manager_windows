//! Mỗi 5 giây: xem bảng tiến trình, quyết định ưu tiên CPU, áp dụng. Phát hiện Excel đang mở file nặng.
use super::{Agent, Notice, shell::Task};
use crate::bridge::{Excel, Managed, service_ok};
use mw_core::i18n::{f, t};
use mw_core::ipc::{SetPriority, cmd};
use mw_core::log;
use mw_core::priority::{Level, ProcessSnapshot, decide};
use mw_core::processes::ProcessSample;
use mw_core::util::*;
use mw_win::{desktop, pipe, priority, reg};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Controller {
    applier: priority::Applier,
    elevated: Elevated,
    top_used: Vec<String>,
    top_at: Option<Instant>,
    excel_cpu: VecDeque<f64>,
    excel_file: Option<String>,
    excel_file_at: Option<Instant>,
    /// File đã báo nặng (rỗng = không rõ tên file).
    notified: Option<String>,
}

/// Không đủ quyền (tiến trình chạy admin) thì nhờ dịch vụ nền; lỗi một lần thì không thử lại PID đó.
#[derive(Default)]
struct Elevated {
    failed: HashSet<u32>,
    retry: Option<Instant>,
}

impl Elevated {
    fn set(&mut self, pid: u32, level: Level, eco: bool, clear_eco: bool) -> bool {
        if self.failed.contains(&pid) || self.retry.is_some_and(|t| Instant::now() < t) {
            return false;
        }
        let r = service_ok(cmd::SET_PRIORITY, SetPriority { pid, level, eco, clear_eco });
        if !r.ok {
            self.failed.insert(pid);
            // Không có dịch vụ (bản portable/chưa cài): 10 phút sau mới thử lại.
            if r.error.as_deref() == Some(pipe::NO_SERVICE) {
                self.retry = Some(Instant::now() + Duration::from_secs(600));
            }
        }
        r.ok
    }
}

impl Controller {
    pub fn tick(&mut self, a: &Agent) {
        let cfg = a.host.config();
        let opt = &cfg.priority;
        if self.top_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(1800)) {
            let top = a.host.db.top_apps(now() - chrono::Duration::days(7), now(), 10, &HashMap::new()).unwrap_or_default();
            self.top_used = top.iter().map(|u| u.name().to_string()).collect();
            self.top_at = Some(Instant::now());
        }
        // App nền đang làm máy quá tải: vẫn tạm hạ dù tính năng "Ưu tiên CPU" tắt (có công tắc riêng ở tab Lịch sử tải).
        let overloading = a.overloading.lock().unwrap().clone();
        let samples = a.processes();
        let heavy = self.excel(a, &samples);
        if !opt.enabled && overloading.is_empty() {
            self.stop(a);
            return;
        }
        if self.elevated.failed.len() > 2000 {
            self.elevated.failed.clear(); // PID được dùng lại sau một thời gian
        }
        // Mức ưu tiên chỉ đọc cho tiến trình có thể phải đổi (phải mở từng tiến trình nên tốn CPU).
        let top = self.top_used.iter().take(opt.top_used_count.max(0) as usize);
        let excel = "EXCEL".to_string();
        let names = CiSet::new(opt.pinned.iter().chain(&opt.background).chain(&opt.throttle_when_excel_heavy).chain(top).chain(&overloading).chain([&excel]));
        let foreground = desktop::foreground_pid();
        let snaps: Vec<ProcessSnapshot> = samples
            .into_iter()
            .map(|p| {
                let wanted = names.contains(&p.name) || self.applier.managed.contains_key(&p.pid);
                let (current, eco) = if wanted { priority::query(p.pid) } else { (None, false) };
                ProcessSnapshot { pid: p.pid, name: p.name, current, foreground: p.pid == foreground, cpu: p.cpu, ram: p.ram, eco }
            })
            .collect();
        let decisions = decide(&snaps, &self.top_used, opt, heavy, &CiSet::new(&overloading));
        let e = &mut self.elevated;
        self.applier.apply(&decisions, &snaps, &mut |p, l, eco, c| e.set(p, l, eco, c));
        let reasons: HashMap<u32, &str> = decisions.iter().map(|d| (d.pid, d.reason)).collect();
        let mut managed: Vec<Managed> = self
            .applier
            .managed
            .iter()
            .map(|(pid, m)| Managed {
                pid: *pid,
                name: m.name.clone(),
                original: m.original,
                applied: m.applied,
                reason: reasons.get(pid).unwrap_or(&"").to_string(),
            })
            .collect();
        managed.sort_by(|x, y| x.name.to_lowercase().cmp(&y.name.to_lowercase()).then(x.pid.cmp(&y.pid)));
        a.status.lock().unwrap().managed = managed;
    }

    /// Trả lại mức ưu tiên ban đầu cho mọi tiến trình đã đổi.
    pub fn stop(&mut self, a: &Agent) {
        let e = &mut self.elevated;
        self.applier.restore_all(&mut |p, l, eco, c| e.set(p, l, eco, c));
        a.status.lock().unwrap().managed.clear();
    }

    /// Excel có đang nặng không; vừa chuyển sang nặng thì báo.
    fn excel(&mut self, a: &Agent, samples: &[ProcessSample]) -> bool {
        let excel: Vec<&ProcessSample> = samples.iter().filter(|p| eq_ci(&p.name, "EXCEL")).collect();
        if excel.is_empty() {
            self.excel_cpu.clear();
            self.notified = None;
            a.status.lock().unwrap().excel = Excel::default();
            return false;
        }
        let ram = excel.iter().map(|p| p.ram).sum();
        self.excel_cpu.push_back(excel.iter().map(|p| p.cpu).sum());
        if self.excel_cpu.len() > 6 {
            self.excel_cpu.pop_front(); // trung bình 30 giây
        }
        let cpu = self.excel_cpu.iter().sum::<f64>() / self.excel_cpu.len() as f64;
        if self.excel_file_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(30)) {
            let pids: Vec<u32> = excel.iter().map(|p| p.pid).collect();
            self.excel_file = desktop::windows(true).iter().filter(|w| pids.contains(&w.pid)).find_map(|w| reg::guess_excel_file(&w.title));
            self.excel_file_at = Some(Instant::now());
        }
        let bytes = self.excel_file.as_ref().and_then(|f| std::fs::metadata(f).ok()).map(|m| m.len() as i64);
        let heavy = a.host.config().excel.is_heavy(bytes, ram, cpu);
        a.status.lock().unwrap().excel = Excel { running: true, heavy, file: self.excel_file.clone(), file_bytes: bytes, ram, cpu };
        let key = self.excel_file.clone().unwrap_or_default();
        if heavy && self.notified.as_ref() != Some(&key) {
            self.notified = Some(key);
            let text = match &self.excel_file {
                None => t("Excel_HeavyNotifyUnknown"),
                Some(p) => f("Excel_HeavyNotify", &[("file", &file_name(p))]),
            };
            log::info("excel", &text);
            a.shell.post(Task::Notify(Notice { text, tab: "priority".into(), excel: self.excel_file.clone(), warning: true }));
        }
        heavy
    }
}
