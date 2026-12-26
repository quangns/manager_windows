//! Gộp tiến trình cùng tên thành app, và cảnh báo app chạy ngầm ngốn tài nguyên.
use crate::Utc;
use crate::util::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// App: có cửa sổ. Background: chạy ngầm trong phiên người dùng. System: dịch vụ, tiến trình Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProcessKind {
    App,
    Background,
    System,
}

#[derive(Clone, Debug, Default)]
pub struct ProcessSample {
    pub pid: u32,
    pub name: String,
    pub path: Option<String>,
    pub session: u32,
    pub has_window: bool,
    pub cpu: f64,
    pub ram: i64,
    pub io: f64,
    pub threads: u32,
}

/// Các tiến trình cùng tên gộp thành một app (Chrome có thể vài chục tiến trình).
#[derive(Clone, Debug)]
pub struct AppGroup {
    pub name: String,
    pub path: Option<String>,
    pub kind: ProcessKind,
    pub cpu: f64,
    pub ram: i64,
    pub pids: Vec<u32>,
    pub io: f64,
    pub threads: u32,
    pub max_threads: u32,
}

pub fn group(samples: &[ProcessSample], session: u32, windows_dir: &str) -> Vec<AppGroup> {
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<(AppGroup, bool, bool)> = vec![];
    for s in samples {
        let i = *index.entry(s.name.to_lowercase()).or_insert_with(|| {
            let g = AppGroup { name: s.name.clone(), path: None, kind: ProcessKind::System, cpu: 0.0, ram: 0, pids: vec![], io: 0.0, threads: 0, max_threads: 0 };
            out.push((g, false, false));
            out.len() - 1
        });
        let (g, window, mine) = &mut out[i];
        g.path = g.path.take().or_else(|| s.path.clone());
        g.cpu += s.cpu;
        g.ram += s.ram;
        g.io += s.io;
        g.threads += s.threads;
        g.max_threads = g.max_threads.max(s.threads);
        g.pids.push(s.pid);
        *window |= s.has_window;
        *mine |= s.session == session;
    }
    out.into_iter()
        .map(|(mut g, window, mine)| {
            let in_windows = !windows_dir.is_empty() && g.path.as_deref().is_some_and(|p| starts_with_ci(p, windows_dir));
            // Không thuộc phiên của người dùng (session 0: dịch vụ) hoặc nằm trong thư mục Windows → hệ thống.
            g.kind = if window {
                ProcessKind::App
            } else if !mine || in_windows {
                ProcessKind::System
            } else {
                ProcessKind::Background
            };
            g
        })
        .collect()
}

/// Tiến trình đang ngốn CPU: hiện cả khi bộ lọc mặc định ẩn tiến trình hệ thống. Hai ngưỡng để dòng không nhấp nháy.
pub fn is_hot(was_hot: bool, cpu: f64) -> bool {
    cpu >= if was_hot { 2.0 } else { 5.0 }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct MonitorOptions {
    /// Báo khi app chạy ngầm dùng nhiều tài nguyên liên tục.
    pub alerts_enabled: bool,
    pub cpu_percent: i32,
    pub ram_mb: i32,
    /// Vượt ngưỡng liên tục bao lâu mới báo (tránh báo khi chỉ tăng vọt chốc lát).
    pub sustain_seconds: i32,
    /// Đã báo một app thì bao lâu sau mới báo lại app đó.
    pub cooldown_minutes: i32,
    /// Tên tiến trình không cần báo (vd. app sao lưu chạy đêm).
    pub ignored: Vec<String>,
}

impl Default for MonitorOptions {
    fn default() -> Self {
        MonitorOptions { alerts_enabled: true, cpu_percent: 25, ram_mb: 1500, sustain_seconds: 60, cooldown_minutes: 30, ignored: vec![] }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BackgroundAlert {
    pub name: String,
    /// true: quá CPU; false: quá RAM.
    pub cpu_over: bool,
    pub cpu: f64,
    pub ram: i64,
}

/// Theo dõi app chạy ngầm vượt ngưỡng CPU/RAM liên tục, báo một lần rồi chờ hết thời gian nghỉ.
#[derive(Default)]
pub struct BackgroundAlerts(HashMap<String, (Option<Utc>, Option<Utc>)>);

impl BackgroundAlerts {
    pub fn update(&mut self, groups: &[AppGroup], now: Utc, opt: &MonitorOptions) -> Vec<BackgroundAlert> {
        let mut alerts = vec![];
        if !opt.alerts_enabled {
            return alerts;
        }
        let mut seen = CiSet::default();
        for g in groups.iter().filter(|g| g.kind == ProcessKind::Background && !contains_ci(&opt.ignored, &g.name)) {
            seen.insert(&g.name);
            let st = self.0.entry(g.name.to_lowercase()).or_default();
            let cpu_over = g.cpu >= opt.cpu_percent as f64;
            if !cpu_over && g.ram < (opt.ram_mb as i64) << 20 {
                st.0 = None;
                continue;
            }
            let since = *st.0.get_or_insert(now);
            let cooled = st.1.is_none_or(|t| (now - t).num_seconds() >= opt.cooldown_minutes as i64 * 60);
            if (now - since).num_seconds() >= opt.sustain_seconds as i64 && cooled {
                alerts.push(BackgroundAlert { name: g.name.clone(), cpu_over, cpu: g.cpu, ram: g.ram });
                st.1 = Some(now);
            }
        }
        // App đã thoát: quên trạng thái "đang vượt ngưỡng" nhưng nhớ lần báo để không báo dồn khi app mở lại ngay.
        for (name, st) in &mut self.0 {
            if !seen.contains(name) {
                st.0 = None;
            }
        }
        alerts
    }
}
