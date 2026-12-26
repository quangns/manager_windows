//! Chuỗi giao diện Việt/Anh (file lang/*.json nhúng trong exe), đổi ngôn ngữ tức thì không cần khởi động lại.
use std::collections::HashMap;
use std::sync::RwLock;

type Strings = HashMap<String, String>;

struct State {
    lang: &'static str,
    strings: Strings,
}

static STATE: RwLock<Option<State>> = RwLock::new(None);

fn load(lang: &str) -> Strings {
    let json = if lang == "vi" { include_str!("../../../lang/vi.json") } else { include_str!("../../../lang/en.json") };
    serde_json::from_str(json).unwrap_or_default()
}

/// `setting`: "vi", "en" hoặc "auto" (theo ngôn ngữ hệ thống, truyền vào `system`).
pub fn set_language(setting: &str, system: &str) {
    let lang = match setting {
        "vi" => "vi",
        "en" => "en",
        _ if system.to_lowercase().starts_with("vi") => "vi",
        _ => "en",
    };
    *STATE.write().unwrap() = Some(State { lang, strings: load(lang) });
}

pub fn lang() -> &'static str {
    STATE.read().unwrap().as_ref().map_or("vi", |s| s.lang)
}

pub fn t(key: &str) -> String {
    if let Some(s) = STATE.read().unwrap().as_ref() {
        return s.strings.get(key).cloned().unwrap_or_else(|| key.to_string());
    }
    set_language("vi", "");
    t(key)
}

/// Chuỗi có chỗ điền `{ten}`.
pub fn f(key: &str, args: &[(&str, &dyn std::fmt::Display)]) -> String {
    let mut s = t(key);
    for (name, value) in args {
        s = s.replace(&format!("{{{name}}}"), &value.to_string());
    }
    s
}

pub fn fs(key: &str, args: &[(&'static str, String)]) -> String {
    args.iter().fold(t(key), |s, (name, value)| s.replace(&format!("{{{name}}}"), value))
}

/// "5 giờ 10 phút", "12 phút".
pub fn duration(seconds: f64) -> String {
    let s = seconds.max(0.0) as i64;
    let (h, m) = (s / 3600, s / 60 % 60);
    if h > 0 { f("Dur_HM", &[("h", &h), ("m", &m)]) } else { f("Dur_M", &[("m", &m.max((seconds > 0.0) as i64))]) }
}

/// Thời gian đã chạy: "3 ngày 2 giờ", "5 giờ 10 phút".
pub fn age(seconds: f64) -> String {
    let s = seconds.max(60.0) as i64;
    if s >= 86400 { f("Age_DH", &[("d", &(s / 86400)), ("h", &(s / 3600 % 24))]) } else { duration(s as f64) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_languages_have_the_same_keys_and_placeholders() {
        let (vi, en) = (load("vi"), load("en"));
        assert!(vi.len() > 700);
        let holes = |s: &str| {
            let mut v: Vec<String> = s.split('{').skip(1).filter_map(|x| x.split_once('}').map(|y| y.0.to_string())).collect();
            v.sort();
            v.dedup();
            v
        };
        for (k, v) in &vi {
            let e = en.get(k).unwrap_or_else(|| panic!("en thiếu {k}"));
            assert_eq!(holes(v), holes(e), "{k}");
        }
        assert_eq!(vi.len(), en.len());
    }
}
