//! "Hộp đen" của máy: mỗi 10 giây ghi tải CPU/GPU/RAM/ổ đĩa/nhiệt độ và các app dùng nhiều nhất xuống đĩa ngay, để sau khi máy
//! nóng, đơ hoặc treo phải tắt nguồn vẫn xem lại được app nào chiếm tài nguyên trước đó.
//! Khi CPU quá tải / máy quá nóng: báo ở khay và đưa app nền gây ra vào danh sách tạm hạ ưu tiên; hết quá tải thì trả lại.
use super::Agent;
use crate::host::describe;
use crate::texts;
use mw_core::i18n::f;
use mw_core::load_history::*;
use mw_core::processes::AppGroup;
use mw_core::util::*;
use mw_core::{Utc, log};
use mw_win::{audio, desktop, hardware, meters, sys};
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Recorder {
    meters: Option<(meters::CpuMeter, meters::DiskMeter, meters::GpuMeter)>,
    tracker: IncidentTracker,
    notified: HashMap<LoadProblem, Instant>,
    run: Option<i64>,
    last_awake: f64,
    last: Option<LoadSample>,
    last_kept: Option<Instant>,
    last_purge: Option<Instant>,
    thermal_needed: Option<Instant>,
}

impl Recorder {
    pub fn tick(&mut self, a: &Agent) {
        let cfg = a.host.config();
        let opt = &cfg.load_history;
        let at = now();
        if !opt.enabled {
            return self.stop(a);
        }
        if self.run.is_none() {
            self.open_run(a, at);
        }
        let awake = sys::awake_seconds();
        let gap = awake - std::mem::replace(&mut self.last_awake, awake);
        let groups = a.groups();
        let primed = self.meters.is_some();
        let (cpu, disk, gpu) = self.meters.get_or_insert_default();
        let (cpu, disk, (gpu, gpu_by_pid)) = (cpu.sample(), disk.sample(), gpu.sample());
        if !primed {
            return; // lần đo đầu chưa có mốc để tính %
        }
        let (cpu_temp, gpu_temp) = self.temperatures(a, cpu, gpu);
        let sample = LoadSample {
            at,
            cpu: round1(cpu),
            gpu: gpu.map(round1),
            ram: round1(sys::memory().used_percent()),
            disk: round1(disk.busy),
            cpu_temp,
            gpu_temp,
            processes: groups.iter().map(|g| g.pids.len() as i32).sum(),
            threads: groups.iter().map(|g| g.threads as i32).sum(),
            apps: top_apps(&groups, &gpu_by_pid, &|g| describe(&g.name, g.path.as_deref())),
        };
        if let Some(before) = self.last.clone().filter(|b| is_stall(gap, b, &sample)) {
            self.stall(a, &before, at, gap);
        }
        self.last = Some(sample.clone());
        let changes = self.tracker.update(&sample, opt);
        // Lúc quá tải giữ mọi lần ghi; lúc bình thường giữ lâu dài mỗi phút một lần.
        let busy = self.tracker.open().next().is_some() || sample.cpu >= opt.cpu_percent || sample.ram >= opt.ram_percent;
        let keep = busy || self.last_kept.is_none_or(|t| t.elapsed() >= Duration::from_secs(55));
        if keep {
            self.last_kept = Some(Instant::now());
        }
        if let Err(e) = a.host.db.add_sample(&sample, keep) {
            log::error("load", e);
        }
        self.throttle(a, &groups, opt);
        for (mut i, change) in changes {
            // Danh sách app bị hạ vừa cập nhật ở trên nằm trong sự cố đang mở.
            if let Some(o) = self.tracker.open().find(|o| o.problem == i.problem && change != IncidentChange::Closed) {
                i = o.clone();
            }
            self.save(a, &i);
            if change == IncidentChange::Opened {
                self.notify(a, &i);
            }
        }
        if self.last_purge.is_none_or(|t| t.elapsed() >= Duration::from_secs(1800)) {
            self.last_purge = Some(Instant::now());
            log::delete_old(14);
            let keep_from = at - chrono::Duration::days(opt.retention_days.clamp(1, 90) as i64);
            if let Err(e) = a.host.db.purge_load(keep_from, at - chrono::Duration::hours(1)) {
                log::error("load", e);
            }
        }
    }

    fn save(&mut self, a: &Agent, i: &LoadIncident) {
        match a.host.db.save_incident(i) {
            Ok(id) => self.tracker.set_id(i.problem, id),
            Err(e) => log::error("load", e),
        }
    }

    /// Chỉ đọc cảm biến khi máy đang làm việc nặng: hỏi nhiệt độ liên tục sẽ đánh thức card rời của laptop, tự nó làm nóng máy.
    fn temperatures(&mut self, a: &Agent, cpu: f64, gpu: Option<f64>) -> (Option<f64>, Option<f64>) {
        if cpu >= 40.0 || gpu.is_some_and(|g| g >= 40.0) || self.tracker.open().next().is_some() {
            self.thermal_needed = Some(Instant::now());
        }
        match self.thermal_needed {
            Some(t) if t.elapsed() < Duration::from_secs(120) => {
                let s = a.thermal.read(9000, false).snapshot;
                (s.cpu_c.filter(|_| s.cpu_source.as_deref() == Some("sensor")), s.gpu_max())
            }
            Some(_) => {
                self.thermal_needed = None;
                a.thermal.release();
                (None, None)
            }
            None => (None, None),
        }
    }

    /// Cập nhật danh sách app nền cần hạ. App đã bị hạ thì giữ tới khi hết sự cố để không hạ rồi nâng liên tục.
    fn throttle(&mut self, a: &Agent, groups: &[AppGroup], opt: &LoadHistoryOptions) {
        let active = self.tracker.open().any(|i| matches!(i.problem, LoadProblem::Cpu | LoadProblem::Heat));
        if !opt.auto_throttle || !active {
            return release(a);
        }
        let mut keep = a.host.never_stop();
        a.host.config().priority.pinned.iter().for_each(|n| _ = keep.insert(n));
        let audio = audio::active_pids();
        groups.iter().filter(|g| g.pids.iter().any(|p| audio.contains(p))).for_each(|g| _ = keep.insert(&g.name));
        let fg = desktop::foreground_pid();
        let foreground = groups.iter().find(|g| g.pids.contains(&fg)).map(|g| g.name.as_str());
        let mut current = a.overloading.lock().unwrap();
        let added: Vec<&AppGroup> = pick_overloading(groups, foreground, &keep).into_iter().filter(|g| !contains_ci(&current, &g.name)).collect();
        if added.is_empty() {
            return;
        }
        log::info("load", format!("quá tải, tạm hạ ưu tiên: {}", added.iter().map(|g| format!("{} {:.0}%", g.name, g.cpu)).collect::<Vec<_>>().join(", ")));
        current.extend(added.iter().map(|g| g.name.clone()));
        drop(current);
        let names: Vec<String> = added.iter().map(|g| describe(&g.name, g.path.as_deref())).collect();
        let mut changed = vec![];
        for i in self.tracker.open().filter(|i| matches!(i.problem, LoadProblem::Cpu | LoadProblem::Heat)) {
            i.throttled.extend(names.iter().filter(|n| !i.throttled.contains(n)).cloned().collect::<Vec<_>>());
            changed.push(i.clone());
        }
        changed.iter().for_each(|i| self.save(a, i));
    }

    fn stall(&mut self, a: &Agent, before: &LoadSample, at: Utc, seconds: f64) {
        let recent: Vec<LoadSample> = self.tracker.recent.iter().filter(|s| s.at >= before.at - chrono::Duration::minutes(2)).cloned().collect();
        let from = if recent.is_empty() { std::slice::from_ref(before) } else { &recent };
        let i = LoadIncident {
            id: 0,
            problem: LoadProblem::Stall,
            start: before.at,
            end: Some(at),
            peak: seconds.round(),
            culprits: culprits(LoadProblem::Stall, from),
            throttled: vec![],
        };
        self.save(a, &i);
        self.notify(a, &i);
    }

    /// Mở phiên ghi. Phiên trước không đóng và Windows ghi nhận máy tắt đột ngột → lưu lại app đang chạy nặng ngay trước đó.
    fn open_run(&mut self, a: &Agent, at: Utc) {
        let db = &a.host.db;
        let (id, previous_closed) = db.start_run(at).unwrap_or_else(|e| {
            log::error("load", e);
            (0, true)
        });
        self.run = Some(id);
        (self.last, self.last_awake) = (None, sys::awake_seconds());
        let Ok(Some(last)) = db.last_sample() else { return };
        let _ = db.close_open_incidents(last.at);
        if previous_closed || !hardware::unexpected_shutdown_since(last.at) {
            return;
        }
        let before = db.samples(last.at - chrono::Duration::minutes(2), last.at).unwrap_or_default();
        let i = LoadIncident {
            id: 0,
            problem: LoadProblem::Crash,
            start: last.at,
            end: Some(last.at),
            peak: last.cpu,
            culprits: culprits(LoadProblem::Crash, &before),
            throttled: vec![],
        };
        self.save(a, &i);
        self.notify(a, &i);
    }

    pub fn stop(&mut self, a: &Agent) {
        let Some(id) = self.run.take() else { return };
        release(a);
        self.meters = None;
        for i in self.tracker.close_all() {
            self.save(a, &i);
        }
        if let Err(e) = a.host.db.stop_run(id, now()) {
            log::error("load", e);
        }
    }

    /// Báo ở khay, mỗi loại tối đa 10 phút một lần. Bấm vào mở tab Lịch sử tải.
    fn notify(&mut self, a: &Agent, i: &LoadIncident) {
        let mut msg = format!("{} {}", texts::incident(i), texts::culprits(i, 2)).trim().to_string();
        if !i.throttled.is_empty() {
            msg = format!("{msg} {}", f("Load_ThrottledNotify", &[("apps", &i.throttled.join(", "))]));
        }
        log::info("load", &msg);
        if self.notified.get(&i.problem).is_none_or(|t| t.elapsed() >= Duration::from_secs(600)) {
            self.notified.insert(i.problem, Instant::now());
            a.notify(msg, "loadhistory");
        }
    }
}

fn release(a: &Agent) {
    let old = std::mem::take(&mut *a.overloading.lock().unwrap());
    if !old.is_empty() {
        log::info("load", format!("hết quá tải, trả lại ưu tiên: {}", old.join(", ")));
    }
}
