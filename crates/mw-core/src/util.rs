//! Tiện ích nhỏ dùng chung: so tên không phân biệt hoa thường, ký tự đại diện, đường dẫn, huỷ thao tác.
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// So hai tên như Windows (không phân biệt hoa thường).
pub fn eq_ci(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || (!(a.is_ascii() && b.is_ascii()) && a.to_lowercase() == b.to_lowercase())
}

pub fn contains_ci<S: AsRef<str>>(list: &[S], name: &str) -> bool {
    list.iter().any(|x| eq_ci(x.as_ref(), name))
}

pub fn starts_with_ci(s: &str, prefix: &str) -> bool {
    let mut it = s.chars().flat_map(char::to_lowercase);
    prefix.chars().flat_map(char::to_lowercase).all(|p| it.next() == Some(p))
}

pub fn ends_with_ci(s: &str, suffix: &str) -> bool {
    s.len() >= suffix.len() && s.is_char_boundary(s.len() - suffix.len()) && eq_ci(&s[s.len() - suffix.len()..], suffix)
}

/// Tập tên không phân biệt hoa thường.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CiSet(HashSet<String>);

impl CiSet {
    pub fn new<S: AsRef<str>>(items: impl IntoIterator<Item = S>) -> Self {
        CiSet(items.into_iter().map(|s| s.as_ref().to_lowercase()).collect())
    }
    pub fn contains(&self, name: &str) -> bool {
        self.0.contains(&name.to_lowercase())
    }
    /// Trả false nếu đã có sẵn.
    pub fn insert(&mut self, name: &str) -> bool {
        self.0.insert(name.to_lowercase())
    }
    pub fn remove(&mut self, name: &str) -> bool {
        self.0.remove(&name.to_lowercase())
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
}

/// Bỏ đuôi ".exe".
pub fn strip_exe(name: &str) -> &str {
    if ends_with_ci(name, ".exe") { &name[..name.len() - 4] } else { name }
}

/// Khớp mẫu có `*` và `?`, không phân biệt hoa thường.
pub fn wildcard(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().flat_map(char::to_lowercase).collect();
    let n: Vec<char> = name.chars().flat_map(char::to_lowercase).collect();
    let (mut i, mut j, mut star, mut mark) = (0, 0, None, 0);
    while j < n.len() {
        if i < p.len() && p[i] == '*' {
            star = Some(i);
            mark = j;
            i += 1;
        } else if i < p.len() && (p[i] == '?' || p[i] == n[j]) {
            i += 1;
            j += 1;
        } else if let Some(s) = star {
            i = s + 1;
            mark += 1;
            j = mark;
        } else {
            return false;
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

pub const SEP: char = std::path::MAIN_SEPARATOR;

/// Đường dẫn tuyệt đối, bỏ dấu phân cách ở cuối (trừ gốc ổ đĩa).
pub fn full_path(p: &str) -> String {
    let abs = std::path::absolute(p).map(|x| x.to_string_lossy().into_owned()).unwrap_or_else(|_| p.to_string());
    trim_sep(&abs).to_string()
}

pub fn trim_sep(p: &str) -> &str {
    let t = p.trim_end_matches(['/', '\\']);
    if t.is_empty() || t.ends_with(':') { &p[..(t.len() + 1).min(p.len())] } else { t }
}

fn same(a: &str, b: &str) -> bool {
    if cfg!(windows) { eq_ci(a, b) } else { a == b }
}

pub fn same_path(a: &str, b: &str) -> bool {
    same(&full_path(a), &full_path(b))
}

/// `path` có nằm trong `root` (hoặc bằng `root`) không, so sánh như Windows.
pub fn is_under(path: &str, root: &str) -> bool {
    let (p, mut r) = (full_path(path), full_path(root));
    if same(&p, &r) {
        return true;
    }
    if !r.ends_with(SEP) {
        r.push(SEP);
    }
    if cfg!(windows) { starts_with_ci(&p, &r) } else { p.starts_with(&r) }
}

pub fn file_name(p: &str) -> &str {
    p.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or(p)
}

/// Phần mở rộng kèm dấu chấm, chữ thường ("" nếu không có).
pub fn extension(p: &str) -> String {
    let n = file_name(p);
    n.rfind('.').map(|i| n[i..].to_lowercase()).unwrap_or_default()
}

pub fn parent(p: &str) -> Option<String> {
    Path::new(p).parent().map(|x| x.to_string_lossy().into_owned()).filter(|x| !x.is_empty())
}

pub fn join(a: &str, b: &str) -> String {
    Path::new(a).join(b).to_string_lossy().into_owned()
}

/// Thay %BIEN% bằng giá trị biến môi trường; biến không có thì giữ nguyên.
pub fn expand_env(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 1..];
        match tail.find('%') {
            Some(j) if j > 0 && std::env::var(&tail[..j]).is_ok() => {
                out.push_str(&std::env::var(&tail[..j]).unwrap_or_default());
                rest = &tail[j + 1..];
            }
            _ => {
                out.push('%');
                rest = tail;
            }
        }
    }
    out + rest
}

pub fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

/// Cờ huỷ dùng chung giữa luồng giao diện và luồng làm việc.
#[derive(Clone, Default, Debug)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
    pub fn is_set(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Dung lượng dạng dễ đọc: 1.5 GB, 320 MB, 12 KB.
pub fn format_bytes(b: i64) -> String {
    let b = b.max(0) as f64;
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let (mut v, mut i) = (b, 0);
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{v:.0} B") } else { format!("{} {}", trim_num(v, 1), U[i]) }
}

/// Số thập phân tối đa `digits` chữ số lẻ, bỏ số 0 thừa.
pub fn trim_num(v: f64, digits: usize) -> String {
    let s = format!("{v:.digits$}");
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s }
}

pub fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

pub fn from_unix(s: i64) -> crate::Utc {
    chrono::DateTime::from_timestamp(s, 0).unwrap_or_default()
}

pub fn now() -> crate::Utc {
    chrono::Utc::now()
}
