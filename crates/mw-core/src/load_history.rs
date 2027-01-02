//! "Hộp đen" của máy: ghi tải và app dùng nhiều nhất, nhận ra quá tải/nóng/treo và chỉ ra app gây ra.
use crate::Utc;
use crate::priority::is_protected;
use crate::processes::{AppGroup, ProcessKind};
use crate::util::*;
use chrono::TimeDelta;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct LoadHistoryOptions {
    /// Ghi lại tải máy và app dùng nhiều nhất mỗi 10 giây để tra lại sau khi máy nóng/treo.
    pub enabled: bool,
    /// Khi CPU quá tải hoặc máy quá nóng: tạm hạ ưu tiên app chạy nền gây ra, hết quá tải thì trả lại.
    pub auto_throttle: bool,
    pub retention_days: i32,
    pub cpu_percent: f64,
    pub ram_percent: f64,
    pub cpu_temp_c: f64,
    pub gpu_temp_c: f64,
    /// Một tiến trình có nhiều luồng hơn ngần này gần như chắc chắn bị lỗi rò rỉ luồng.
    pub threads_per_process: i32,
    /// Vượt ngưỡng liên tục bao lâu mới coi là sự cố.
    pub sustain_seconds: i32,
    /// Xuống dưới ngưỡng liên tục bao lâu thì coi là đã hết.
    pub recover_seconds: i32,
}

impl Default for LoadHistoryOptions {
    fn default() -> Self {
        LoadHistoryOptions {
            enabled: true,
            auto_throttle: true,
            retention_days: 7,
            cpu_percent: 90.0,
            ram_percent: 92.0,
            cpu_temp_c: 90.0,
            gpu_temp_c: 87.0,
            threads_per_process: 3000,
            sustain_seconds: 30,
            recover_seconds: 60,
        }
    }
}

/// Một app (gộp tiến trình cùng tên) trong một lần ghi. `max_threads`: số luồng của tiến trình nhiều luồng nhất.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct LoadApp {
    pub name: String,
    pub display: String,
    pub processes: i32,
    pub cpu: f64,
    pub gpu: f64,
    pub ram: i64,
    pub threads: i32,
    pub max_threads: i32,
    pub io: f64,
}

/// Tải toàn máy tại một thời điểm, kèm các app dùng nhiều nhất. Nhiệt độ None = không đọc được cảm biến.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LoadSample {
    pub at: Utc,
    pub cpu: f64,
    pub gpu: Option<f64>,
    pub ram: f64,
    pub disk: f64,
    pub cpu_temp: Option<f64>,
    pub gpu_temp: Option<f64>,
    pub processes: i32,
    pub threads: i32,
    pub apps: Vec<LoadApp>,
}

/// Stall: máy đơ rồi tự hồi. Crash: máy tắt đột ngột (treo phải tắt nguồn, màn hình xanh, mất điện).
/// Tên được lưu trong DB: không đổi.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LoadProblem {
    Cpu,
    Ram,
    Heat,
    Threads,
    Stall,
    Crash,
}

impl LoadProblem {
    pub const ALL: [LoadProblem; 6] = [Self::Cpu, Self::Ram, Self::Heat, Self::Threads, Self::Stall, Self::Crash];
    pub fn name(self) -> String {
        format!("{self:?}")
    }
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == s)
    }
}

/// Một lần máy quá tải/nóng/treo và các app dùng nhiều nhất ngay trước và trong lúc đó.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadIncident {
    pub id: i64,
    pub problem: LoadProblem,
    pub start: Utc,
    /// None = đang diễn ra.
    pub end: Option<Utc>,
    /// %, °C, số luồng, hoặc số giây bị đơ, tuỳ `problem`. Crash: % CPU lần ghi cuối.
    pub peak: f64,
    pub culprits: Vec<LoadApp>,
    /// Tên hiển thị các app đã bị tạm hạ ưu tiên.
    pub throttled: Vec<String>,
}

/// Các app đáng ghi lại: dùng nhiều nhất theo từng loại tài nguyên (gộp trùng).
pub fn top_apps(groups: &[AppGroup], gpu_by_pid: &HashMap<u32, f64>, describe: &dyn Fn(&AppGroup) -> String) -> Vec<LoadApp> {
    let all: Vec<(&AppGroup, f64)> =
        groups.iter().map(|g| (g, g.pids.iter().filter_map(|p| gpu_by_pid.get(p)).copied().fold(0.0, f64::max))).collect();
    let mut picked: Vec<usize> = vec![];
    let mut take = |min: f64, count: usize, key: &dyn Fn(&(&AppGroup, f64)) -> f64| {
        let mut v: Vec<usize> = (0..all.len()).filter(|i| key(&all[*i]) >= min).collect();
        v.sort_by(|a, b| key(&all[*b]).total_cmp(&key(&all[*a])));
        for i in v.into_iter().take(count) {
            if !picked.contains(&i) {
                picked.push(i);
            }
        }
    };
    take(0.5, 6, &|x| x.0.cpu);
    take(0.0, 5, &|x| x.0.ram as f64);
    take(0.0, 3, &|x| x.0.threads as f64);
    take(0.0, 2, &|x| x.0.max_threads as f64);
    take(1.0, 3, &|x| x.1);
    take(1048576.0, 3, &|x| x.0.io);
    picked
        .into_iter()
        .map(|i| {
            let (g, gpu) = all[i];
            LoadApp {
                name: g.name.clone(),
                display: describe(g),
                processes: g.pids.len() as i32,
                cpu: round1(g.cpu),
                gpu: round1(gpu),
                ram: g.ram,
                threads: g.threads as i32,
                max_threads: g.max_threads as i32,
                io: g.io.round(),
            }
        })
        .collect()
}

/// Gộp theo app trên nhiều lần ghi (app + CPU cao nhất), trung bình có trọng số thời gian: lúc quá tải ghi dày (10 giây),
/// lúc rảnh ghi thưa (1 phút). App vắng mặt trong một lần ghi (không thuộc nhóm dùng nhiều) tính là 0% lúc đó.
pub fn summarize(samples: &[LoadSample]) -> Vec<(LoadApp, f64)> {
    let mut total = 0.0;
    let mut acc: HashMap<String, (LoadApp, f64)> = HashMap::new();
    for (i, s) in samples.iter().enumerate() {
        let seconds = samples.get(i + 1).map_or(10.0, |n| (n.at - s.at).num_milliseconds() as f64 / 1000.0);
        let w = seconds.clamp(1.0, 60.0); // máy tắt/ngủ giữa hai lần ghi: không kéo dài số liệu cũ
        total += w;
        for a in &s.apps {
            let (x, peak) = acc.entry(a.name.to_lowercase()).or_default();
            x.name.clone_from(&a.name);
            x.display.clone_from(&a.display);
            x.cpu += a.cpu * w;
            x.gpu += a.gpu * w;
            x.io += a.io * w;
            x.ram = x.ram.max(a.ram);
            x.threads = x.threads.max(a.threads);
            x.max_threads = x.max_threads.max(a.max_threads);
            x.processes = x.processes.max(a.processes);
            *peak = peak.max(a.cpu);
        }
    }
    let mut v: Vec<_> = acc.into_values().collect();
    for (a, _) in &mut v {
        a.cpu /= total;
        a.gpu /= total;
        a.io /= total;
    }
    v.sort_by(|a, b| b.0.cpu.total_cmp(&a.0.cpu));
    v
}

/// App đáng nghi nhất cho một loại sự cố, nặng nhất lên đầu.
pub fn culprits(problem: LoadProblem, samples: &[LoadSample]) -> Vec<LoadApp> {
    let mut apps: Vec<LoadApp> = summarize(samples).into_iter().map(|x| x.0).collect();
    let load = |a: &LoadApp| a.cpu + a.gpu;
    let by_ram = |a: &LoadApp| a.ram as f64;
    let key: &dyn Fn(&LoadApp) -> f64 = match problem {
        LoadProblem::Ram => &by_ram,
        LoadProblem::Threads => &|a| a.max_threads as f64,
        // App gần như không dùng gì thì không nêu tên (quá tải do driver/ngắt phần cứng sẽ ra danh sách rỗng).
        LoadProblem::Heat => {
            apps.retain(|a| load(a) >= 1.0);
            &load
        }
        LoadProblem::Cpu => {
            apps.retain(|a| a.cpu >= 1.0);
            &|a| a.cpu
        }
        // Treo/tắt đột ngột chưa biết do đâu: RAM gần đầy thì nghi app giữ RAM, không thì app dùng CPU/GPU.
        _ if samples.last().is_some_and(|s| s.ram >= 90.0) => &by_ram,
        _ => &load,
    };
    apps.sort_by(|a, b| key(b).total_cmp(&key(a)));
    apps.truncate(4);
    apps
}

/// App ghi mỗi vài giây mà bị ngắt quãng lâu (không tính lúc máy ngủ) trong khi máy đang quá tải → máy đã bị đơ.
/// Ngắt quãng mà không quá tải thì bỏ qua (vd. Modern Standby cũng tạm dừng app).
pub fn is_stall(awake_gap: f64, before: &LoadSample, after: &LoadSample) -> bool {
    let strained = |s: &LoadSample| s.cpu >= 85.0 || s.ram >= 90.0 || s.disk >= 90.0;
    awake_gap >= 40.0 && (strained(before) || strained(after))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum IncidentChange {
    Opened,
    Updated,
    Closed,
}

#[derive(Default)]
struct Watch {
    over_since: Option<Utc>,
    last_over: Utc,
    peak: f64,
    incident: Option<LoadIncident>,
}

/// Theo dõi từng loại quá tải: vượt ngưỡng đủ lâu thì mở sự cố, xuống dưới ngưỡng đủ lâu thì đóng.
#[derive(Default)]
pub struct IncidentTracker {
    states: [Watch; 4],
    /// Các lần ghi trong 5 phút gần nhất.
    pub recent: Vec<LoadSample>,
}

const WATCHED: [LoadProblem; 4] = [LoadProblem::Cpu, LoadProblem::Ram, LoadProblem::Heat, LoadProblem::Threads];

impl IncidentTracker {
    pub fn open(&mut self) -> impl Iterator<Item = &mut LoadIncident> {
        self.states.iter_mut().filter_map(|s| s.incident.as_mut())
    }

    pub fn update(&mut self, s: &LoadSample, opt: &LoadHistoryOptions) -> Vec<(LoadIncident, IncidentChange)> {
        let mut changes = vec![];
        // Máy vừa ngủ/tắt app: số liệu trước đó không còn liền mạch.
        if let Some(l) = self.recent.last()
            && !(TimeDelta::zero()..=TimeDelta::minutes(2)).contains(&(s.at - l.at))
        {
            changes.extend(self.close_all().into_iter().map(|i| (i, IncidentChange::Closed)));
        }
        self.recent.push(s.clone());
        self.recent.retain(|x| s.at - x.at <= TimeDelta::minutes(5));
        let recent = &self.recent;
        // Lấy thêm số liệu 2 phút trước lúc vượt ngưỡng để thấy app nào đẩy tải lên.
        let since = |p, start: Utc| {
            let v: Vec<LoadSample> = recent.iter().filter(|x| x.at >= start - TimeDelta::minutes(2)).cloned().collect();
            culprits(p, &v)
        };
        for (st, problem) in self.states.iter_mut().zip(WATCHED) {
            let (over, value) = measure(problem, s, opt);
            if over {
                let start = *st.over_since.get_or_insert(s.at);
                st.last_over = s.at;
                let higher = value > st.peak;
                st.peak = st.peak.max(value);
                match &mut st.incident {
                    None if (s.at - start).num_seconds() >= opt.sustain_seconds as i64 => {
                        let i = LoadIncident { id: 0, problem, start, end: None, peak: st.peak, culprits: since(problem, start), throttled: vec![] };
                        changes.push((i.clone(), IncidentChange::Opened));
                        st.incident = Some(i);
                    }
                    Some(i) if higher => {
                        i.peak = st.peak;
                        i.culprits = since(problem, i.start);
                        changes.push((i.clone(), IncidentChange::Updated));
                    }
                    _ => {}
                }
            } else if st.incident.is_none() {
                (st.over_since, st.peak) = (None, 0.0);
            } else if (s.at - st.last_over).num_seconds() >= opt.recover_seconds as i64
                && let Some(i) = close(st)
            {
                changes.push((i, IncidentChange::Closed));
            }
        }
        changes
    }

    /// Ghi lại id sau khi lưu xuống DB.
    pub fn set_id(&mut self, problem: LoadProblem, id: i64) {
        if let Some(i) = self.open().find(|i| i.problem == problem) {
            i.id = id;
        }
    }

    /// Đóng mọi sự cố đang mở (app thoát, tắt tính năng, máy vừa ngủ) và quên số liệu cũ.
    pub fn close_all(&mut self) -> Vec<LoadIncident> {
        self.recent.clear();
        self.states
            .iter_mut()
            .filter_map(|s| {
                let i = close(s);
                (s.over_since, s.peak) = (None, 0.0);
                i
            })
            .collect()
    }
}

fn close(st: &mut Watch) -> Option<LoadIncident> {
    let mut i = st.incident.take()?;
    i.end = Some(st.last_over);
    (st.over_since, st.peak) = (None, 0.0);
    Some(i)
}

fn measure(p: LoadProblem, s: &LoadSample, o: &LoadHistoryOptions) -> (bool, f64) {
    match p {
        LoadProblem::Cpu => (s.cpu >= o.cpu_percent, s.cpu),
        LoadProblem::Ram => (s.ram >= o.ram_percent, s.ram),
        LoadProblem::Heat => {
            let hot = s.cpu_temp.filter(|t| *t >= o.cpu_temp_c).into_iter().chain(s.gpu_temp.filter(|t| *t >= o.gpu_temp_c)).reduce(f64::max);
            (hot.is_some(), hot.unwrap_or(0.0))
        }
        LoadProblem::Threads => {
            let max = s.apps.iter().map(|a| a.max_threads).max().unwrap_or(0);
            (max >= o.threads_per_process, max as f64)
        }
        _ => (false, 0.0),
    }
}

/// Chọn app được tạm hạ ưu tiên khi CPU quá tải / máy quá nóng. Chỉ app nền của người dùng đang thật sự ngốn CPU;
/// không đụng cửa sổ đang dùng, app hệ thống và app trong `keep` (danh sách "không bao giờ ngủ", app ghim ưu tiên,
/// app đang phát âm thanh). Không bao giờ tự tắt app.
pub fn pick_overloading<'a>(groups: &'a [AppGroup], foreground: Option<&str>, keep: &CiSet) -> Vec<&'a AppGroup> {
    let mut v: Vec<&AppGroup> = groups
        .iter()
        .filter(|g| {
            g.cpu >= 10.0
                && g.kind != ProcessKind::System
                && !is_protected(&g.name)
                && !foreground.is_some_and(|f| eq_ci(f, &g.name))
                && !keep.contains(&g.name)
        })
        .collect();
    v.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
    v
}

/// Một khoảng thời gian trên biểu đồ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChartView {
    pub from: Utc,
    pub to: Utc,
}

impl ChartView {
    /// Không cho phóng hẹp hơn 10 phút: lúc máy rảnh cứ ~1 phút mới ghi một lần.
    pub const MIN_SECS: i64 = 600;

    pub fn span_ms(&self) -> i64 {
        (self.to - self.from).num_milliseconds().max(1)
    }

    /// Phóng to (factor < 1) hoặc thu nhỏ (factor > 1) quanh điểm `center` (0–1 theo chiều ngang của khoảng đang xem),
    /// giữ điểm đó đứng yên dưới con trỏ. Không ra ngoài khoảng đã tải.
    pub fn zoom(self, all: ChartView, center: f64, factor: f64) -> ChartView {
        let center = center.clamp(0.0, 1.0);
        let full = all.span_ms();
        let span = ((self.span_ms() as f64 * factor) as i64).clamp((Self::MIN_SECS * 1000).min(full), full);
        let pivot = self.from + TimeDelta::milliseconds((self.span_ms() as f64 * center) as i64);
        let from = pivot - TimeDelta::milliseconds((span as f64 * center) as i64);
        ChartView { from, to: from + TimeDelta::milliseconds(span) }.clamp_to(all)
    }

    /// Dời khoảng đang xem `fraction` lần bề rộng của nó (dương = về sau).
    pub fn pan(self, all: ChartView, fraction: f64) -> ChartView {
        let shift = TimeDelta::milliseconds((self.span_ms() as f64 * fraction) as i64);
        ChartView { from: self.from + shift, to: self.to + shift }.clamp_to(all)
    }

    pub fn contains(&self, other: ChartView) -> bool {
        self.from <= other.from && other.to <= self.to
    }

    pub fn overlaps(&self, from: Utc, to: Utc) -> bool {
        from <= self.to && to >= self.from
    }

    /// Nới thêm `margin` mỗi bên, không ra ngoài `all`.
    pub fn widen(self, all: ChartView, margin: TimeDelta) -> ChartView {
        ChartView { from: (self.from - margin).max(all.from), to: (self.to + margin).min(all.to) }
    }

    /// Dời vừa đủ để chứa `inner` (hẹp hơn hoặc bằng), giữ nguyên bề rộng.
    pub fn follow(self, inner: ChartView) -> ChartView {
        let shift = (inner.from - self.from).min(TimeDelta::zero()) + (inner.to - self.to).max(TimeDelta::zero());
        ChartView { from: self.from + shift, to: self.to + shift }
    }

    /// Đẩy vào trong khoảng `all`, giữ nguyên bề rộng.
    fn clamp_to(self, all: ChartView) -> ChartView {
        let span = TimeDelta::milliseconds(self.span_ms().min(all.span_ms()));
        let from = self.from.max(all.from).min(all.to - span);
        ChartView { from, to: from + span }
    }
}
