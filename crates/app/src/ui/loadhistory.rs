//! Lịch sử tải: biểu đồ CPU/RAM, các lần máy quá tải và app dùng nhiều nhất trong khoảng hoặc tại một thời điểm.
use super::*;
use crate::texts::{self, number};
use mw_core::Utc;
use mw_core::i18n::duration;
use mw_core::load_history::{ChartView, LoadApp, LoadIncident, LoadProblem, LoadSample, summarize};
use mw_core::util::*;
use std::fmt::Write;

const TAB: usize = 8;
const HOURS: [i64; 4] = [1, 6, 24, 168];
const MAX_POINTS: i64 = 600;

struct Data {
    /// Từ lần ghi cũ nhất tới lúc mở: kéo được trong khoảng này.
    limit: ChartView,
    /// Phần đã đọc vào `samples`. Kéo gần tới mép thì đọc thêm (xem `LoadTab::fetch`).
    loaded: ChartView,
    /// Khoảng đã chọn (1 giờ, 24 giờ...), dời theo khi kéo. Bảng app và danh sách sự cố tính trên khoảng này.
    period: ChartView,
    /// Khoảng đang xem trên biểu đồ: cả `period` hoặc một đoạn đã phóng to trong đó.
    view: ChartView,
    /// Khoảng đang xem lúc bắt đầu kéo.
    drag_from: ChartView,
    samples: Vec<LoadSample>,
    /// Vị trí trong `samples` của các điểm vẽ lên biểu đồ.
    points: Vec<usize>,
    /// Mọi sự cố trong `limit`.
    incidents: Vec<LoadIncident>,
    fetching: bool,
}

impl Data {
    /// Vị trí 0–1 trên trục thời gian của khoảng đang xem.
    fn x(&self, at: Utc) -> f64 {
        ((at - self.view.from).num_milliseconds() as f64 / self.view.span_ms() as f64).clamp(0.0, 1.0)
    }

    /// Gộp các lần ghi trong khoảng đang xem về tối đa 600 điểm; mỗi ô lấy lần có CPU cao nhất để không mất đỉnh.
    /// Phóng to thì ô nhỏ lại nên thấy được từng lần ghi. Lấy thêm một điểm mỗi bên để đường chạy tới mép.
    fn rebucket(&mut self) {
        let (from, to) = (self.view.from, self.view.to);
        // Ô tính theo giờ tuyệt đối để đường không rung khi kéo.
        let bucket = ((to - from).num_seconds() / MAX_POINTS).max(1);
        let first = self.samples.partition_point(|s| s.at < from).saturating_sub(1);
        let last = (self.samples.partition_point(|s| s.at <= to) + 1).min(self.samples.len());
        let slot = |s: &LoadSample| s.at.timestamp().div_euclid(bucket);
        let mut points: Vec<usize> = vec![];
        for i in first..last {
            match points.last_mut() {
                Some(p) if slot(&self.samples[*p]) == slot(&self.samples[i]) => {
                    if self.samples[i].cpu > self.samples[*p].cpu {
                        *p = i;
                    }
                }
                _ => points.push(i),
            }
        }
        self.points = points;
    }

    /// Các lần ghi trong `period`.
    fn period_samples(&self) -> &[LoadSample] {
        let first = self.samples.partition_point(|s| s.at < self.period.from);
        let last = self.samples.partition_point(|s| s.at <= self.period.to);
        &self.samples[first..last.max(first)]
    }

    fn incident_end(&self, i: &LoadIncident) -> Utc {
        i.end.unwrap_or(self.limit.to)
    }

    fn period_incidents(&self) -> impl Iterator<Item = &LoadIncident> {
        self.incidents.iter().filter(|i| self.period.overlaps(i.start, self.incident_end(i)))
    }

    fn nearest(&self, x: f64, all: impl Iterator<Item = usize>) -> Option<usize> {
        all.min_by(|a, b| (self.x(self.samples[*a].at) - x).abs().total_cmp(&(self.x(self.samples[*b].at) - x).abs()))
    }

    /// Lệnh vẽ đường SVG; cách nhau quá xa là lúc máy tắt hoặc ngủ thì ngắt nét.
    fn path(&self, ram: bool, w: f64, h: f64) -> String {
        let max_gap = ((self.view.to - self.view.from).num_seconds() / 100).max(180);
        let (mut s, mut last) = (String::new(), None::<Utc>);
        for p in self.points.iter().map(|i| &self.samples[*i]) {
            let v = if ram { p.ram } else { p.cpu };
            let (x, y) = (self.x(p.at) * w, (1.0 - v.clamp(0.0, 100.0) / 100.0) * h);
            let _ = match last {
                Some(l) if (p.at - l).num_seconds() <= max_gap => write!(s, "L{x:.1} {y:.1}"),
                _ => write!(s, "M{x:.1} {y:.1}L{:.1} {y:.1}", x + 0.5), // điểm lẻ vẫn thấy được
            };
            last = Some(p.at);
        }
        s
    }
}

fn local(at: Utc, format: &str) -> String {
    at.with_timezone(&chrono::Local).format(format).to_string()
}

fn read(host: &Host, v: ChartView) -> Vec<LoadSample> {
    let mut samples = host.db.samples(v.from, v.to).unwrap_or_default();
    samples.sort_by_key(|s| s.at);
    samples
}

fn load(host: &Host, hours: i64) -> Data {
    let to = now();
    let period = ChartView { from: to - chrono::Duration::hours(hours), to };
    let oldest = host.db.first_sample_at().ok().flatten().unwrap_or(to);
    let limit = ChartView { from: oldest.min(period.from), to };
    let incidents = host.db.incidents(limit.from).unwrap_or_default();
    let mut d = Data { limit, loaded: period, period, view: period, drag_from: period, samples: read(host, period), points: vec![], incidents, fetching: false };
    d.rebucket();
    d
}

fn moment(s: &LoadSample) -> String {
    let mut v = vec![format!("CPU {:.0}%", s.cpu), format!("RAM {:.0}%", s.ram)];
    v.extend(s.gpu.map(|g| format!("GPU {g:.0}%")));
    v.push(f("Load_DiskN", &[("n", &format!("{:.0}", s.disk))]));
    v.extend(s.cpu_temp.map(|c| format!("CPU {c:.0} °C")));
    v.extend(s.gpu_temp.map(|c| format!("GPU {c:.0} °C")));
    v.push(f("Load_ThreadsN", &[("n", &number(s.threads as i64))]));
    v.join(" · ")
}

fn tooltip(s: &LoadSample) -> String {
    let mut apps: Vec<&LoadApp> = s.apps.iter().collect();
    apps.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
    let mut text = format!("{}\n{}", local(s.at, "%H:%M:%S %d/%m"), moment(s));
    for a in apps.iter().take(3) {
        let _ = write!(text, "\n{}: {}% CPU, {}", a.display, trim_num(a.cpu, 1), format_bytes(a.ram));
    }
    text
}

fn incident_row(i: &LoadIncident) -> LoadIncidentRow {
    let sudden = matches!(i.problem, LoadProblem::Crash | LoadProblem::Stall);
    let mut time = local(i.start, "%H:%M %d/%m");
    if !sudden {
        let lasted = i.end.map_or_else(|| t("Load_Ongoing"), |e| duration((e - i.start).num_seconds() as f64));
        let _ = write!(time, " · {lasted}");
    }
    let bad = sudden || i.problem == LoadProblem::Heat && i.peak >= 95.0;
    LoadIncidentRow {
        time: time.into(),
        text: texts::incident(i).into(),
        culprits: texts::culprits(i, 4).into(),
        action: if i.throttled.is_empty() { String::new() } else { f("Load_Throttled", &[("apps", &i.throttled.join(", "))]) }.into(),
        tone: if bad { tone::CRITICAL } else { tone::WARN },
    }
}

pub struct LoadTab {
    ctx: Rc<Ctx>,
    grid: Grid,
    data: Rc<RefCell<Option<Data>>>,
    /// Tăng mỗi lần mở hoặc làm mới, để bỏ kết quả đọc thêm đã cũ.
    version: StdCell<u32>,
    selected: StdCell<Option<Utc>>,
    apps: RefCell<Vec<(LoadApp, f64)>>,
}

impl LoadTab {
    pub fn new(ctx: Rc<Ctx>) -> Rc<Self> {
        let columns = vec![
            flex("Col_App", 1.0).sort(),
            fixed("CPU", 80.0).right().sort(),
            fixed("Load_ColPeakCpu", 110.0).right().sort(),
            fixed("GPU", 80.0).right().sort(),
            fixed("RAM", 100.0).right().sort(),
            fixed("Load_ColThreads", 80.0).right().sort(),
        ];
        let me = Rc::new(LoadTab { ctx, grid: Grid::new(columns, (usize::MAX, false)), data: Default::default(), version: Default::default(), selected: Default::default(), apps: Default::default() });
        me.labels();
        let win = me.ctx.win();
        let g = win.global::<Load>();
        let c = me.ctx.host.config();
        g.set_recording(c.load_history.enabled);
        g.set_throttle(c.load_history.auto_throttle);
        let d = me.data.clone();
        g.on_path(move |ram, w, h, _| d.borrow().as_ref().map(|d| d.path(ram == 1, w as f64, h as f64)).unwrap_or_default().into());
        let d = me.data.clone();
        g.on_nearest(move |x, _| {
            let d = d.borrow();
            let Some((d, i)) = d.as_ref().and_then(|d| Some((d, d.nearest(x as f64, d.points.iter().copied())?))) else { return LoadPoint::default() };
            let s = &d.samples[i];
            LoadPoint { ok: true, x: d.x(s.at) as f32, cpu: s.cpu as f32 / 100.0, ram: s.ram as f32 / 100.0, tip: tooltip(s).into() }
        });
        let a = me.clone();
        g.on_refresh(move || a.show());
        let a = me.clone();
        g.on_select(move |x| {
            let at = a.data.borrow().as_ref().and_then(|d| Some(d.samples[d.nearest(x as f64, d.points.iter().copied())?].at));
            a.select(at);
        });
        let a = me.clone();
        g.on_show_incident(move |i| {
            // Các app ngay trước lúc sự cố bắt đầu.
            let at = a.data.borrow().as_ref().and_then(|d| Some(d.period_incidents().nth(i as usize)?.start));
            // Đang phóng to mà sự cố nằm ngoài khoảng đang xem: dời cho sự cố vào giữa.
            if let Some(at) = at {
                a.change_view(|d| {
                    if at >= d.view.from && at <= d.view.to { d.view } else { d.view.pan(d.limit, (at - d.view.from).num_milliseconds() as f64 / d.view.span_ms() as f64 - 0.5) }
                });
            }
            a.select(at);
        });
        let a = me.clone();
        g.on_clear(move || a.select(None));
        let a = me.clone();
        g.on_zoom(move |center, factor| a.change_view(|d| d.view.zoom(d.period, center as f64, factor as f64)));
        let a = me.clone();
        g.on_pan_start(move || {
            if let Some(d) = a.data.borrow_mut().as_mut() {
                d.drag_from = d.view;
            }
        });
        let a = me.clone();
        g.on_pan(move |fraction| a.change_view(|d| d.drag_from.pan(d.limit, fraction as f64)));
        let a = me.clone();
        g.on_pan_end(move || a.fill_period());
        let a = me.clone();
        g.on_reset_zoom(move || a.change_view(|d| d.period));
        let a = me.clone();
        g.on_sort(move |c| {
            a.grid.sort_by(c as usize);
            a.ctx.win().global::<Load>().set_apps(a.grid.data());
            a.fill_apps();
        });
        let a = me.clone();
        g.on_copy(move || a.copy());
        let a = me.clone();
        g.on_set_recording(move |on| {
            a.ctx.win().global::<Load>().set_recording(on);
            a.ctx.save(|c| c.load_history.enabled = on);
            a.ctx.status(TAB, t("Saved"));
        });
        let a = me.clone();
        g.on_set_throttle(move |on| {
            a.ctx.win().global::<Load>().set_throttle(on);
            a.ctx.save(|c| c.load_history.auto_throttle = on);
            a.ctx.status(TAB, t("Saved"));
        });
        me
    }

    fn labels(&self) {
        let win = self.ctx.win();
        let g = win.global::<Load>();
        g.set_periods(strings(["Load_Period1h", "Load_Period6h", "Load_Period24h", "Period_7d"].map(t)));
        g.set_apps(self.grid.data());
    }

    fn fill(&self) {
        let win = self.ctx.win();
        let g = win.global::<Load>();
        if let Some(d) = &*self.data.borrow() {
            let (from, to) = (d.view.from, d.view.to);
            let long = to - from > chrono::Duration::hours(25);
            let short = to - from < chrono::Duration::hours(2);
            let past = d.period.to < d.limit.to;
            g.set_has_data(!d.samples.is_empty());
            // Đã kéo về quá khứ thì phải thấy ngày.
            let fmt = if long || past { "%d/%m %H:%M" } else if short { "%H:%M:%S" } else { "%H:%M" };
            g.set_ticks(strings((0..5).map(|i| local(from + (to - from) * i / 4, fmt))));
            g.set_zoomed(d.view != d.period);
            g.set_can_pan(d.view != d.limit);
            g.set_past(past);
            let band = |i: &LoadIncident| LoadBand { x: d.x(i.start) as f32, w: (d.x(d.incident_end(i)) - d.x(i.start)) as f32 };
            g.set_bands(list(d.incidents.iter().filter(|i| d.view.overlaps(i.start, d.incident_end(i))).map(band).collect()));
        }
        g.set_rev(g.get_rev() + 1);
    }

    /// Danh sách sự cố và bảng app của `period`. Không gọi liên tục lúc đang kéo vì phải cộng lại mọi lần ghi.
    fn fill_period(&self) {
        if let Some(d) = &*self.data.borrow() {
            self.ctx.win().global::<Load>().set_incidents(list(d.period_incidents().map(incident_row).collect()));
        }
        self.select(self.selected.get());
    }

    /// Đọc thêm khi `period` tới gần mép phần đã đọc. Chỉ giữ phần quanh `period` để nhẹ RAM.
    fn fetch(self: &Rc<Self>) {
        let want = {
            let mut guard = self.data.borrow_mut();
            let Some(d) = guard.as_mut() else { return };
            let span = d.period.to - d.period.from;
            if d.fetching || d.loaded.contains(d.period.widen(d.limit, span / 4)) {
                return;
            }
            d.fetching = true;
            d.period.widen(d.limit, span.max(chrono::Duration::hours(6)))
        };
        let (host, me, version) = (self.ctx.host.clone(), self.clone(), self.version.get());
        work(move || read(&host, want), move |samples| {
            if me.version.get() != version {
                return;
            }
            {
                let mut guard = me.data.borrow_mut();
                let Some(d) = guard.as_mut() else { return };
                (d.samples, d.loaded, d.fetching) = (samples, want, false);
                d.rebucket();
            }
            // Thời điểm đã chọn không còn trong phần đang giữ thì bỏ chọn.
            if me.selected.get().is_some_and(|at| !want.overlaps(at, at)) {
                me.selected.set(None);
            }
            me.fill();
            me.fill_period();
            me.fetch(); // trong lúc đọc có thể đã kéo đi tiếp
        });
    }

    /// Đổi khoảng đang xem rồi vẽ lại; thời điểm đang chọn giữ nguyên (vạch dời theo).
    fn change_view(self: &Rc<Self>, view: impl FnOnce(&Data) -> ChartView) {
        {
            let mut guard = self.data.borrow_mut();
            let Some(d) = guard.as_mut() else { return };
            let v = view(d);
            if v == d.view {
                return;
            }
            d.view = v;
            d.period = d.period.follow(v);
            d.rebucket();
        }
        self.fill();
        let win = self.ctx.win();
        let g = win.global::<Load>();
        let guard = self.data.borrow();
        let x = match (self.selected.get(), &*guard) {
            (Some(at), Some(d)) if at >= d.view.from && at <= d.view.to => d.x(at) as f32,
            _ => -1.0,
        };
        g.set_selected(x);
        drop(guard);
        self.fetch();
    }

    /// Có chọn thời điểm: app lúc đó. Không chọn: trung bình cả khoảng thời gian.
    fn select(&self, at: Option<Utc>) {
        self.selected.set(at);
        let win = self.ctx.win();
        let g = win.global::<Load>();
        let guard = self.data.borrow();
        let Some(d) = &*guard else { return };
        let one = at.and_then(|at| (0..d.samples.len()).min_by_key(|i| (d.samples[*i].at - at).num_seconds().abs())).map(|i| &d.samples[i]);
        let (apps, title) = match one {
            Some(s) => (summarize(std::slice::from_ref(s)), f("Load_AppsAt", &[("time", &local(s.at, "%H:%M:%S %d/%m")), ("load", &moment(s))])),
            None => (summarize(d.period_samples()), t("Load_AppsPeriod")),
        };
        g.set_apps_title(title.into());
        g.set_selected(at.filter(|at| *at >= d.view.from && *at <= d.view.to).map_or(-1.0, |at| d.x(at) as f32));
        *self.apps.borrow_mut() = apps.into_iter().take(30).collect();
        drop(guard);
        self.fill_apps();
    }

    fn fill_apps(&self) {
        let apps = self.apps.borrow();
        let mut v: Vec<&(LoadApp, f64)> = apps.iter().collect();
        let (by, desc) = self.grid.order.get();
        v.sort_by(|a, b| {
            let o = match by {
                0 => a.0.display.to_lowercase().cmp(&b.0.display.to_lowercase()),
                1 => a.0.cpu.total_cmp(&b.0.cpu),
                2 => a.1.total_cmp(&b.1),
                3 => a.0.gpu.total_cmp(&b.0.gpu),
                4 => a.0.ram.cmp(&b.0.ram),
                5 => a.0.threads.cmp(&b.0.threads),
                _ => std::cmp::Ordering::Equal,
            };
            if desc { o.reverse() } else { o }
        });
        let line = |(a, peak): &&(LoadApp, f64)| -> Line {
            let gpu = if a.gpu < 0.5 { "–".into() } else { format!("{:.0}%", a.gpu) };
            vec![txt(a.display.as_str()).tip(a.name.as_str()), num(format!("{}%", trim_num(a.cpu, 1))), num(format!("{}%", trim_num(*peak, 1))), num(gpu), num(format_bytes(a.ram)), num(number(a.threads as i64))].into()
        };
        self.grid.set(v.iter().map(line).collect());
        self.ctx.win().global::<Load>().set_app_count(v.len() as i32);
    }

    /// Báo cáo dạng chữ để gửi người hỗ trợ.
    fn copy(&self) {
        let win = self.ctx.win();
        let g = win.global::<Load>();
        let period = match &*self.data.borrow() {
            Some(d) if d.period.to < d.limit.to => format!("{} – {}", local(d.period.from, "%H:%M %d/%m"), local(d.period.to, "%H:%M %d/%m")),
            _ => g.get_periods().row_data(g.get_period() as usize).unwrap_or_default().into(),
        };
        let mut s = format!("Manager Windows {} — {}, {period}\r\n\r\n{}\r\n", host::edition_label(), t("Tab_LoadHistory"), t("Load_Incidents"));
        if g.get_incidents().row_count() == 0 {
            let _ = write!(s, "- {}\r\n", t("Load_NoIncidents"));
        }
        for i in g.get_incidents().iter() {
            let _ = write!(s, "- {}\r\n", format!("{}: {} {} {}", i.time, i.text, i.culprits, i.action).trim_end());
        }
        let _ = write!(s, "\r\n{}\r\n", g.get_apps_title());
        for (a, peak) in self.apps.borrow().iter().take(15) {
            let threads = f("Load_ThreadsN", &[("n", &number(a.threads as i64))]);
            let _ = write!(s, "- {} [{}]: CPU {:.1}% (max {peak:.1}%), GPU {:.0}%, RAM {}, {threads}\r\n", a.display, a.name, a.cpu, a.gpu, format_bytes(a.ram));
        }
        let r = desktop::copy_text(self.ctx.hwnd(), &s);
        self.ctx.status(TAB, r.map_or_else(|e| error_text(e.message()), |()| t("Load_Copied")));
    }
}

impl Page for Rc<LoadTab> {
    fn show(&self) {
        let hours = HOURS[self.ctx.win().global::<Load>().get_period().clamp(0, 3) as usize];
        let me = self.clone();
        self.ctx.run(TAB, move |host| load(host, hours), move |d| {
            *me.data.borrow_mut() = Some(d);
            me.version.set(me.version.get() + 1);
            me.selected.set(None);
            me.fill();
            me.fill_period();
            String::new()
        });
    }
    /// Dữ liệu 7 ngày khá lớn, rời tab thì bỏ.
    fn hide(&self) {
        self.data.take();
        self.grid.set(vec![]);
    }
    fn relabel(&self) {
        self.labels();
        self.fill();
        self.fill_period();
    }
}
