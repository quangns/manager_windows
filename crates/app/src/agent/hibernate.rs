//! Ngủ đông app không dùng: tạm dừng mọi tiến trình của app (kể cả tiến trình con) và trả RAM cho Windows; app giữ nguyên
//! trạng thái. Đánh thức ngay khi app được đưa lên trước, khôi phục từ thu nhỏ, hoặc có tiến trình mới cùng tên.
use super::Agent;
use crate::bridge::{SleepCandidate, Sleeping};
use mw_core::hibernation::*;
use mw_core::priority::is_protected;
use mw_core::processes::{ProcessKind, ProcessSample, group};
use mw_core::util::*;
use mw_core::{Utc, log};
use mw_win::{audio, desktop, process, sys};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

/// Tiến trình đã tạm dừng, kèm thời điểm khởi động để không nhầm khi PID bị dùng lại (tick .NET, cùng định dạng file cũ).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Frozen {
    pid: u32,
    start_ticks: i64,
}

/// Mốc của DateTime.Ticks (năm 1) so với FILETIME (năm 1601).
const NET_EPOCH: i64 = 504_911_232_000_000_000;

struct Asleep {
    name: String,
    processes: Vec<Frozen>,
    since: Utc,
    ram: i64,
}

struct State {
    asleep: Vec<Asleep>,
    activity: ActivityTracker,
    verdicts: Vec<SleepCandidate>,
}

pub struct Hibernation {
    state: Mutex<State>,
    /// Bộ lấy mẫu riêng: % CPU và tốc độ đọc ghi phải là trung bình cả 30 giây.
    sampler: Mutex<process::Sampler>,
    file: String,
}

impl Hibernation {
    pub fn new(file: String) -> Self {
        let state = State { asleep: vec![], activity: ActivityTracker::new(now()), verdicts: vec![] };
        Hibernation { state: Mutex::new(state), sampler: Default::default(), file }
    }

    pub fn list(&self) -> Vec<Sleeping> {
        let s = self.state.lock().unwrap();
        s.asleep.iter().map(|a| Sleeping { name: a.name.clone(), processes: a.processes.len(), since: a.since, ram: a.ram }).collect()
    }

    pub fn names(&self) -> CiSet {
        CiSet::new(self.state.lock().unwrap().asleep.iter().map(|a| a.name.clone()))
    }

    pub fn any(&self) -> bool {
        !self.state.lock().unwrap().asleep.is_empty()
    }

    /// Một cửa sổ vừa được đưa lên trước hoặc khôi phục từ thu nhỏ. Cửa sổ có thể thuộc tiến trình con (tên khác tên app).
    pub fn activated(&self, pid: u32) {
        let mut s = self.state.lock().unwrap();
        let sleeping = s.asleep.iter().find(|a| a.processes.iter().any(|p| p.pid == pid)).map(|a| a.name.clone());
        let Some(name) = sleeping.or_else(|| process::path(pid).map(|p| strip_exe(file_name(&p)).to_string())) else { return };
        s.activity.mark(&name, now());
        let wake = s.asleep.iter().any(|a| eq_ci(&a.name, &name));
        drop(s);
        if wake {
            self.wake(&name, "foreground");
        }
    }

    /// Mỗi giây khi có app đang ngủ: phòng khi Windows không phát sự kiện, hoặc app có tiến trình mới (mở file bằng app đó).
    pub fn wake_check(&self) {
        let asleep: Vec<(String, HashSet<u32>)> =
            self.state.lock().unwrap().asleep.iter().map(|a| (a.name.clone(), a.processes.iter().map(|p| p.pid).collect())).collect();
        if asleep.is_empty() {
            return;
        }
        let fg = desktop::foreground_pid();
        let all = process::snapshot();
        for (name, known) in asleep {
            let mut mine = all.iter().filter(|p| eq_ci(&p.name, &name)).peekable();
            if known.contains(&fg) {
                self.wake(&name, "foreground");
            } else if mine.peek().is_none() {
                self.wake(&name, "closed"); // app đã bị đóng trong lúc ngủ: tiến trình con còn sót chạy tiếp để tự thoát
            } else if mine.any(|p| !known.contains(&p.pid)) {
                self.wake(&name, "new-process");
            }
        }
    }

    pub fn tick(&self, a: &Agent) {
        let cfg = a.host.config();
        let opt = &cfg.hibernation;
        let fg = desktop::foreground_pid();
        if let Some(p) = process::path(fg) {
            self.state.lock().unwrap().activity.mark(strip_exe(file_name(&p)), now());
        }
        if !opt.enabled {
            if self.any() {
                self.wake_all("disabled");
            }
            self.state.lock().unwrap().verdicts.clear();
            a.status.lock().unwrap().candidates.clear();
            return;
        }
        let samples = self.sampler.lock().unwrap().sample();
        let by_pid: HashMap<u32, &ProcessSample> = samples.iter().map(|s| (s.pid, s)).collect();
        let parents = process::parents(&process::snapshot());
        let (audio, clipboard, minimized) = (audio::active_pids(), desktop::clipboard_pids(), desktop::all_minimized_by_pid());
        let mut sleep = vec![];
        let mut view = vec![];
        for g in group(&samples, sys::session(), sys::windows_dir()).into_iter().filter(|g| g.kind == ProcessKind::App) {
            let tree: Vec<&ProcessSample> =
                with_descendants(&g.pids, &parents).iter().filter_map(|p| by_pid.get(p).copied()).filter(|s| s.session == sys::session()).collect();
            let mut windows = g.pids.iter().filter_map(|p| minimized.get(p)).peekable();
            let c = Candidate {
                has_window: true,
                all_minimized: windows.peek().is_some() && windows.all(|m| *m),
                cpu: tree.iter().map(|s| s.cpu).sum(),
                io: tree.iter().map(|s| s.io).sum(),
                ram: tree.iter().map(|s| s.ram).sum(),
                playing_audio: tree.iter().any(|s| audio.contains(&s.pid)),
                owns_clipboard: tree.iter().any(|s| clipboard.contains(&s.pid)),
                foreground: tree.iter().any(|s| s.pid == fg),
                pids: tree.iter().map(|s| s.pid).collect(),
                name: g.name,
            };
            let mut s = self.state.lock().unwrap();
            // Cửa sổ đang dùng thuộc tiến trình con của app (tên khác): vẫn tính là app đang được dùng.
            if c.foreground {
                s.activity.mark(&c.name, now());
            }
            let idle_seconds = (now() - s.activity.last_active(&c.name)).num_seconds();
            let verdict = decide(&c, idle_seconds, opt, s.asleep.iter().any(|x| eq_ci(&x.name, &c.name)));
            view.push(SleepCandidate { name: c.name.clone(), path: g.path, verdict, ram: c.ram, processes: c.pids.len(), idle_seconds });
            if verdict == Verdict::Hibernate {
                sleep.push(c);
            }
        }
        self.state.lock().unwrap().verdicts = view.clone();
        a.status.lock().unwrap().candidates = view;
        for c in sleep {
            self.freeze(&c.name, &c.pids, c.ram);
        }
    }

    /// Cho ngủ ngay một app (nút trên giao diện). Vẫn tôn trọng các điều kiện an toàn trừ thời gian không dùng.
    pub fn now(&self, name: &str) -> Verdict {
        use Verdict::*;
        let known = self.state.lock().unwrap().verdicts.iter().find(|v| eq_ci(&v.name, name)).map(|v| v.verdict);
        if let Some(v) = known.filter(|v| !matches!(v, Hibernate | InUse | NotMinimized | TooSmall)) {
            return v;
        }
        let all = process::snapshot();
        let mine: Vec<_> = all.iter().filter(|p| p.session == sys::session() && eq_ci(&p.name, name)).collect();
        let roots: Vec<u32> = mine.iter().map(|p| p.pid).collect();
        if roots.is_empty() || is_protected(name) {
            return NoWindow;
        }
        let pids: Vec<u32> = with_descendants(&roots, &process::parents(&all)).into_iter().collect();
        self.freeze(name, &pids, mine.iter().map(|p| p.ram).sum());
        Hibernate
    }

    fn freeze(&self, name: &str, pids: &[u32], ram: i64) {
        // Tiến trình đã bị tạm dừng trong app khác đang ngủ: không tạm dừng lần hai, vì số lần tạm dừng cộng dồn,
        // đánh thức một lần sẽ không đủ và app vẫn đứng.
        let already: HashSet<u32> = self.state.lock().unwrap().asleep.iter().flat_map(|a| a.processes.iter().map(|p| p.pid)).collect();
        let mut done = vec![];
        for p in process::snapshot().iter().filter(|p| pids.contains(&p.pid) && p.pid != std::process::id() && !already.contains(&p.pid)) {
            if !is_protected(&p.name) && process::suspend(p.pid, true) {
                done.push(Frozen { pid: p.pid, start_ticks: p.start + NET_EPOCH });
            }
        }
        if done.is_empty() {
            return;
        }
        // Trả RAM sau khi đã tạm dừng hết: app không chạy nên không nạp lại ngay.
        done.iter().for_each(|p| _ = process::trim(p.pid));
        log::info("hibernation", format!("cho ngủ {name}: {} tiến trình, {}", done.len(), format_bytes(ram)));
        self.state.lock().unwrap().asleep.push(Asleep { name: name.into(), processes: done, since: now(), ram });
        self.persist();
    }

    pub fn wake(&self, name: &str, reason: &str) {
        let mut s = self.state.lock().unwrap();
        let Some(i) = s.asleep.iter().position(|a| eq_ci(&a.name, name)) else { return };
        let app = s.asleep.remove(i);
        s.activity.mark(name, now());
        drop(s);
        resume(&app.processes);
        self.persist();
        log::info("hibernation", format!("đánh thức {name} ({reason})"));
    }

    pub fn wake_all(&self, reason: &str) {
        for a in self.list() {
            self.wake(&a.name, reason);
        }
    }

    fn persist(&self) {
        let all: Vec<Frozen> = self.state.lock().unwrap().asleep.iter().flat_map(|a| a.processes.clone()).collect();
        if all.is_empty() {
            let _ = std::fs::remove_file(&self.file);
        } else if let Err(e) = std::fs::write(&self.file, serde_json::to_string(&all).unwrap_or_default()) {
            log::error("hibernation", e);
        }
    }

    /// App bị tắt đột ngột khi còn app đang ngủ: lần chạy sau đánh thức lại hết.
    pub fn wake_from_last_run(&self) {
        let Ok(text) = std::fs::read_to_string(&self.file) else { return };
        let list: Vec<Frozen> = serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap_or_default();
        resume(&list);
        let _ = std::fs::remove_file(&self.file);
        log::info("hibernation", format!("đánh thức {} tiến trình còn ngủ từ lần chạy trước", list.len()));
    }
}

/// Chỉ chạy tiếp đúng tiến trình đã tạm dừng (PID có thể đã bị một tiến trình khác dùng lại).
fn resume(list: &[Frozen]) {
    let start: HashMap<u32, i64> = process::snapshot().iter().map(|p| (p.pid, p.start + NET_EPOCH)).collect();
    for p in list.iter().filter(|p| start.get(&p.pid) == Some(&p.start_ticks)) {
        process::suspend(p.pid, false);
    }
}
