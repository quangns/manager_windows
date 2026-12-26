//! Thời gian dùng app: biểu đồ theo giờ và danh sách app dùng nhiều.
use super::*;
use crate::bridge::service;
use crate::texts::number;
use mw_core::i18n::duration;
use mw_core::ipc::{self, LaunchCounts};
use mw_core::priority::{self, AppChoice};
use mw_core::usage::AppUsage;
use mw_core::util::*;
use std::collections::HashMap;

const TAB: usize = 6;
const DAYS: [i64; 3] = [1, 7, 30];

#[derive(Default)]
struct Data {
    apps: Vec<AppUsage>,
    hours: [f64; 24],
    launches: bool,
}

pub struct UsageTab {
    ctx: Rc<Ctx>,
    grid: Grid,
    data: RefCell<Data>,
}

fn load(host: &Host, days: i64) -> Data {
    let to = now();
    let today = chrono::Local::now().date_naive().and_hms_opt(0, 0, 0).and_then(|d| d.and_local_timezone(chrono::Local).earliest());
    let from = if days == 1 { today.map_or(to, |d| d.to_utc()) } else { to - chrono::Duration::days(days) };
    // Số lần mở lấy từ dịch vụ nền; không có dịch vụ thì để trống.
    let launches = service::<HashMap<String, i64>>(ipc::cmd::GET_LAUNCH_COUNTS, LaunchCounts { from_utc: from, to_utc: to });
    bridge::tell(cmd::FLUSH_USAGE, ());
    Data {
        launches: launches.is_ok(),
        apps: host.db.top_apps(from, to, 50, &launches.unwrap_or_default()).unwrap_or_default(),
        hours: host.db.hourly_seconds(from, to).unwrap_or_default(),
    }
}

impl UsageTab {
    pub fn new(ctx: Rc<Ctx>) -> Rc<Self> {
        let columns = vec![fixed("Col_App", 170.0).sort(), fixed("Col_ActiveTime", 110.0).right().sort(), fixed("Col_Launches", 90.0).right().sort(), fixed("Col_Sessions", 90.0).right().sort(), flex("Col_Path", 1.0), fixed("", 120.0)];
        let me = Rc::new(UsageTab { ctx, grid: Grid::new(columns, (1, true)), data: Default::default() });
        let win = me.ctx.win();
        let g = win.global::<Usage>();
        me.labels();
        let a = me.clone();
        g.on_refresh(move || a.show());
        let a = me.clone();
        g.on_sort(move |c| {
            a.grid.sort_by(c as usize);
            a.labels();
        });
        let a = me.clone();
        g.on_pin(move |i| a.pin(i as usize));
        me
    }

    fn labels(&self) {
        let win = self.ctx.win();
        let g = win.global::<Usage>();
        g.set_apps(self.grid.data());
        g.set_periods(strings([t("Period_Today"), t("Period_7d"), t("Period_30d")]));
        self.fill();
    }

    fn fill(&self) {
        let (by, desc) = self.grid.order.get();
        self.data.borrow_mut().apps.sort_by(|a, b| {
            let o = match by {
                0 => b.name().to_lowercase().cmp(&a.name().to_lowercase()),
                2 => a.launches.cmp(&b.launches),
                3 => a.sessions.cmp(&b.sessions),
                _ => a.seconds.total_cmp(&b.seconds),
            };
            if desc != (by == 0) { o.reverse() } else { o }
        });
        let win = self.ctx.win();
        let g = win.global::<Usage>();
        let d = self.data.borrow();
        let config = self.ctx.host.config();
        let line = |a: &AppUsage| -> Line {
            let pin = if config.priority.choice(a.name()) == AppChoice::Priority { "Usage_Unpin" } else { "Usage_Pin" };
            let launches = if d.launches { number(a.launches) } else { "–".into() };
            vec![txt(a.name()), num(duration(a.seconds)), num(launches), num(number(a.sessions)), txt(a.exe.as_str()).tone(tone::MUTED).tip(a.exe.as_str()), links(&[&t(pin)])].into()
        };
        self.grid.set(d.apps.iter().map(line).collect());
        g.set_no_launches(!d.launches);
        g.set_total(f("Usage_Total", &[("time", &duration(d.apps.iter().map(|a| a.seconds).sum()))]).into());
        let max = d.hours.iter().fold(1.0, |m: f64, v| m.max(*v));
        let hour = |(h, s): (usize, &f64)| Hour {
            ratio: (s / max) as f32,
            tip: format!("{h:02}:00–{:02}:00 · {}", (h + 1) % 24, duration(*s)).into(),
            label: if h % 3 == 0 { format!("{h}h") } else { String::new() }.into(),
        };
        g.set_hours(list(d.hours.iter().enumerate().map(hour).collect()));
    }

    /// Ghim / bỏ ghim ưu tiên (cùng danh sách với tab Ưu tiên), lưu và áp dụng ngay.
    fn pin(&self, i: usize) {
        let Some(name) = self.data.borrow().apps.get(i).map(|a| a.name().to_string()) else { return };
        if priority::is_protected(&name) {
            return self.ctx.status(TAB, f("Usage_PinProtected", &[("name", &name)]));
        }
        let pin = self.ctx.host.config().priority.choice(&name) != AppChoice::Priority;
        self.ctx.save(|c| c.priority.set_choice(&name, if pin { AppChoice::Priority } else { AppChoice::Normal }));
        self.fill();
        self.ctx.status(TAB, f(if pin { "Usage_Pinned" } else { "Usage_Unpinned" }, &[("name", &name)]));
    }
}

impl Page for Rc<UsageTab> {
    fn show(&self) {
        let days = DAYS[self.ctx.win().global::<Usage>().get_period().clamp(0, 2) as usize];
        let (host, me) = (self.ctx.host.clone(), self.clone());
        work(move || load(&host, days), move |d| {
            *me.data.borrow_mut() = d;
            me.fill();
        });
    }
    fn relabel(&self) {
        self.labels();
    }
}
