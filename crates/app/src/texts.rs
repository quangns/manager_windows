//! Câu mô tả dùng chung cho thông báo ở khay, tab Lịch sử tải và báo cáo.
use chrono::Local;
use mw_core::i18n::{f, t};
use mw_core::load_history::{LoadApp, LoadIncident, LoadProblem};
use mw_core::util::format_bytes;

/// Số nguyên có phân cách hàng nghìn theo ngôn ngữ giao diện: 12.345 hoặc 12,345.
pub fn number(n: i64) -> String {
    let sep = if mw_core::i18n::lang() == "vi" { '.' } else { ',' };
    let digits = n.unsigned_abs().to_string();
    let mut s = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            s.push(sep);
        }
        s.push(c);
    }
    if n < 0 { format!("-{s}") } else { s }
}

pub fn incident(i: &LoadIncident) -> String {
    let time = i.start.with_timezone(&Local).format("%H:%M %d/%m");
    f(&format!("Load_Msg_{}", i.problem.name()), &[("peak", &number(i.peak.round() as i64)), ("time", &time)])
}

pub fn culprits(i: &LoadIncident, count: usize) -> String {
    let mut text = String::new();
    if !i.culprits.is_empty() {
        let apps: Vec<String> = i.culprits.iter().take(count).map(|a| app(i.problem, a)).collect();
        text = f("Load_Culprits", &[("apps", &apps.join(", "))]);
    }
    // Các app cộng lại chưa tới 40% phần CPU đang dùng: thủ phạm nằm ngoài các tiến trình.
    if i.problem == LoadProblem::Cpu && i.culprits.iter().map(|a| a.cpu).sum::<f64>() < i.peak * 0.4 {
        text = format!("{text} {}", t("Load_Unattributed")).trim().to_string();
    }
    text
}

fn app(p: LoadProblem, a: &LoadApp) -> String {
    let mut parts = vec![];
    if p == LoadProblem::Threads {
        parts.push(f("Load_ThreadsN", &[("n", &number(a.max_threads as i64))]));
    }
    if p != LoadProblem::Ram && a.cpu >= 1.0 {
        parts.push(format!("{:.0}% CPU", a.cpu));
    }
    if p != LoadProblem::Ram && a.gpu >= 1.0 {
        parts.push(format!("{:.0}% GPU", a.gpu));
    }
    if parts.is_empty() || matches!(p, LoadProblem::Stall | LoadProblem::Crash) {
        parts.push(format!("{} RAM", format_bytes(a.ram)));
    }
    format!("{} ({})", a.display, parts.join(", "))
}
