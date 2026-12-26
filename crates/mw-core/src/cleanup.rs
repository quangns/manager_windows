//! Luật dọn rác, lập kế hoạch (chạy thử, không xoá gì) và thực hiện kế hoạch.
use crate::Utc;
use crate::util::*;
use crate::walker::{self, FileEntry};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Default)]
pub enum RuleScope {
    #[default]
    User,
    System,
}
#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Default)]
pub enum CleanupAction {
    #[default]
    Delete,
    Recycle,
}
#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Default)]
pub enum RuleRisk {
    #[default]
    Safe,
    Review,
}
/// Kiểu luật đặc biệt không xử lý bằng quét file.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Default)]
pub enum RuleKind {
    #[default]
    Files,
    RecycleBin,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CleanupRule {
    pub id: String,
    /// Tên hiển thị theo ngôn ngữ: { "vi": "...", "en": "..." }.
    pub name: BTreeMap<String, String>,
    pub kind: RuleKind,
    /// Thư mục gốc; hỗ trợ biến môi trường và ký tự đại diện trong từng đoạn (vd. User Data\*\Cache).
    pub paths: Vec<String>,
    pub patterns: Vec<String>,
    pub exclude_patterns: Vec<String>,
    pub min_age_days: i32,
    pub recursive: bool,
    pub delete_empty_directories: bool,
    pub scope: RuleScope,
    pub action: CleanupAction,
    pub risk: RuleRisk,
    pub enabled_by_default: bool,
}

impl Default for CleanupRule {
    fn default() -> Self {
        CleanupRule {
            id: String::new(),
            name: BTreeMap::new(),
            kind: RuleKind::Files,
            paths: vec![],
            patterns: vec!["*".into()],
            exclude_patterns: vec![],
            min_age_days: 1,
            recursive: true,
            delete_empty_directories: true,
            scope: RuleScope::User,
            action: CleanupAction::Delete,
            risk: RuleRisk::Safe,
            enabled_by_default: true,
        }
    }
}

/// Lấy chuỗi theo ngôn ngữ, không có thì lấy chuỗi đầu tiên.
pub fn localized<'a>(m: &'a BTreeMap<String, String>, lang: &str) -> Option<&'a str> {
    m.get(lang).or_else(|| m.values().next()).map(String::as_str)
}

impl CleanupRule {
    pub fn display_name(&self, lang: &str) -> &str {
        localized(&self.name, lang).unwrap_or(&self.id)
    }
}

/// Bỏ chú thích `//` ngoài chuỗi và dấu phẩy thừa: các file luật cho phép ghi chú.
pub fn strip_json_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.trim_start_matches('\u{feff}').chars().peekable();
    let mut in_str = false;
    while let Some(c) = it.next() {
        if in_str {
            out.push(c);
            if c == '\\' {
                out.extend(it.next());
            } else if c == '"' {
                in_str = false;
            }
        } else if c == '"' {
            in_str = true;
            out.push(c);
        } else if c == '/' && it.peek() == Some(&'/') {
            while it.next_if(|c| *c != '\n').is_some() {}
        } else {
            if (c == ']' || c == '}') && out.trim_end().ends_with(',') {
                out.truncate(out.trim_end().len() - 1);
            }
            out.push(c);
        }
    }
    out
}

pub fn parse_rules(json: &str) -> Result<Vec<CleanupRule>, String> {
    let rules: Vec<CleanupRule> = serde_json::from_str(&strip_json_comments(json)).map_err(|e| e.to_string())?;
    for (i, r) in rules.iter().enumerate() {
        if r.id.trim().is_empty() {
            return Err("Luật dọn thiếu id".into());
        }
        if rules[..i].iter().any(|x| x.id == r.id) {
            return Err(format!("Trùng id luật dọn: {}", r.id));
        }
    }
    Ok(rules)
}

/// Mở rộng đường dẫn trong luật: biến môi trường và ký tự đại diện trong từng đoạn,
/// ví dụ `%LOCALAPPDATA%\Google\Chrome\User Data\*\Cache` → cache của mọi profile Chrome.
pub fn expand_path(pattern: &str) -> Vec<String> {
    let s = expand_env(pattern);
    // Biến môi trường không tồn tại (vd. chạy dưới SYSTEM không có %APPDATA% của user) thì bỏ qua,
    // tránh hiểu nhầm thành thư mục tên "%APPDATA%".
    let mut it = s.split('%');
    it.next();
    if it.clone().count() >= 2 && it.next().is_some_and(|v| !v.is_empty() && !v.contains(['/', '\\'])) {
        return vec![];
    }
    let s = s.replace(['/', '\\'], &SEP.to_string());
    let parts: Vec<String> = s.split(SEP).map(String::from).collect();
    let mut out = vec![];
    expand_parts(&parts, &mut out);
    let mut seen = CiSet::default();
    if cfg!(windows) {
        out.retain(|p| seen.insert(p));
    } else {
        out.dedup();
    }
    out
}

fn expand_parts(parts: &[String], out: &mut Vec<String>) {
    let join_base = |p: &[String]| {
        let mut s = p.join(&SEP.to_string());
        if s.is_empty() || s.ends_with(':') {
            s.push(SEP); // "C:" → "C:\"
        }
        s
    };
    let Some(idx) = parts.iter().position(|p| p.contains(['*', '?'])) else {
        let full = join_base(parts);
        if Path::new(&full).is_dir() {
            out.push(full_path(&full));
        }
        return;
    };
    if idx == 0 {
        return; // không cho đại diện ngay ở gốc
    }
    for dir in walker::directories(&join_base(&parts[..idx])) {
        if wildcard(&parts[idx], file_name(&dir)) {
            let mut rest = vec![dir];
            rest.extend_from_slice(&parts[idx + 1..]);
            expand_parts(&rest, out);
        }
    }
}

/// Thùng rác và cách xoá file; bản Windows nằm ở mw-win, test dùng bản xoá hẳn.
pub trait Deleter {
    fn delete(&self, path: &str) -> std::io::Result<()> {
        std::fs::remove_file(path)
    }
    fn recycle(&self, path: &str) -> std::io::Result<()>;
    fn bin_size(&self) -> i64 {
        0
    }
    fn empty_bin(&self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Xoá hẳn (test, và nền tảng không có Thùng rác).
pub struct PermanentDeleter;
impl Deleter for PermanentDeleter {
    fn recycle(&self, path: &str) -> std::io::Result<()> {
        std::fs::remove_file(path)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub root: String,
    pub path: String,
    pub size: i64,
    pub modified: Utc,
}

#[derive(Clone, Debug)]
pub struct RulePlan {
    pub rule: CleanupRule,
    pub roots: Vec<String>,
    pub files: Vec<Candidate>,
    /// Dung lượng ước tính (với RecycleBin là dung lượng Thùng rác).
    pub bytes: i64,
}

#[derive(Clone, Debug, Default)]
pub struct CleanupPlan {
    pub rules: Vec<RulePlan>,
}

impl CleanupPlan {
    pub fn bytes(&self) -> i64 {
        self.rules.iter().map(|r| r.bytes).sum()
    }
    pub fn file_count(&self) -> usize {
        self.rules.iter().map(|r| r.files.len()).sum()
    }
    /// Bỏ khỏi kế hoạch các file người dùng muốn giữ (bỏ tick khi xem lại danh sách).
    pub fn without(mut self, keep: &CiSet) -> Self {
        for rp in &mut self.rules {
            rp.files.retain(|f| !keep.contains(&f.path));
            if rp.rule.kind != RuleKind::RecycleBin {
                rp.bytes = rp.files.iter().map(|f| f.size).sum();
            }
        }
        self
    }
}

pub fn is_eligible(rule: &CleanupRule, f: &FileEntry, now: Utc) -> bool {
    let name = file_name(&f.path);
    if !rule.patterns.iter().any(|p| wildcard(p, name)) || rule.exclude_patterns.iter().any(|p| wildcard(p, name)) {
        return false;
    }
    // Lấy mốc mới nhất giữa ghi và tạo: thận trọng, file vừa được copy vào cũng không bị xoá ngay.
    let newest = if cfg!(windows) { f.modified.max(f.created) } else { f.modified };
    (now - newest).num_seconds() >= rule.min_age_days as i64 * 86400
}

/// Thư mục đặc biệt do mw-win bổ sung (Desktop, Documents đã đổi chỗ…).
pub static KNOWN_FOLDERS: OnceLock<Vec<String>> = OnceLock::new();

/// Chặn luật cấu hình sai trỏ vào gốc ổ đĩa, thư mục Windows hay hồ sơ người dùng.
pub fn is_dangerous_root(root: &str) -> bool {
    let full = full_path(root);
    if Path::new(&full).parent().is_none() {
        return true;
    }
    let (win, home) = (env("SystemRoot"), if cfg!(windows) { env("USERPROFILE") } else { env("HOME") });
    let mut forbidden = vec![env("APPDATA"), env("LOCALAPPDATA"), env("ProgramFiles"), env("ProgramFiles(x86)"), env("ProgramData")];
    if !win.is_empty() {
        forbidden.push(join(&win, "System32"));
    }
    if !home.is_empty() {
        forbidden.push(join(&home, "Documents"));
        forbidden.push(join(&home, "Desktop"));
    }
    forbidden.extend([win, home]);
    forbidden.iter().chain(KNOWN_FOLDERS.get().into_iter().flatten()).any(|f| !f.is_empty() && eq_ci(&full_path(f), &full))
}

/// Lập danh sách file sẽ xoá (chạy thử). Không xoá gì.
pub fn plan(rules: &[CleanupRule], now: Utc, bin: &dyn Deleter, ct: &Cancel) -> CleanupPlan {
    let mut out = CleanupPlan::default();
    for rule in rules {
        let mut rp = RulePlan { rule: rule.clone(), roots: vec![], files: vec![], bytes: 0 };
        if rule.kind == RuleKind::RecycleBin {
            rp.bytes = bin.bin_size();
        } else {
            for root in rule.paths.iter().flat_map(|p| expand_path(p)) {
                if is_dangerous_root(&root) {
                    continue;
                }
                walker::for_each_file(&root, rule.recursive, &|_| false, ct, &mut |f| {
                    if is_eligible(rule, &f, now) {
                        rp.bytes += f.size;
                        rp.files.push(Candidate { root: root.clone(), path: f.path, size: f.size, modified: f.modified });
                    }
                });
                rp.roots.push(root);
            }
        }
        out.rules.push(rp);
    }
    out
}

#[derive(Clone, Debug, Default)]
pub struct CleanupResult {
    pub freed: i64,
    pub deleted: i32,
    pub failed: i32,
    pub errors: Vec<String>,
}

impl CleanupResult {
    fn error(&mut self, msg: String) {
        self.failed += 1;
        if self.errors.len() < 50 {
            self.errors.push(msg);
        }
    }
}

/// Thực hiện kế hoạch, kiểm tra lại từng file ngay trước khi xoá.
pub fn execute(plan: &CleanupPlan, now: Utc, deleter: &dyn Deleter, ct: &Cancel) -> CleanupResult {
    let mut result = CleanupResult::default();
    for rp in &plan.rules {
        if rp.rule.kind == RuleKind::RecycleBin {
            match deleter.empty_bin() {
                Ok(()) => result.freed += rp.bytes,
                Err(e) => result.error(format!("{}: {e}", rp.rule.id)),
            }
            continue;
        }
        // Thư mục vừa bị chính lần dọn này sửa (xoá file bên trong) thì không xét tuổi khi dọn thư mục rỗng.
        let mut touched = CiSet::default();
        for c in &rp.files {
            if ct.is_set() {
                return result;
            }
            // Kiểm tra lại: file có thể đã đổi từ lúc chạy thử.
            let Ok(m) = std::fs::symlink_metadata(&c.path) else { continue };
            if walker::is_reparse(&m) || m.is_dir() || !is_under(&c.path, &c.root) || has_reparse_ancestor(&c.path, &c.root) {
                continue;
            }
            let entry = FileEntry::new(c.path.clone(), &m);
            if !is_eligible(&rp.rule, &entry, now) {
                continue;
            }
            let done = if rp.rule.action == CleanupAction::Recycle {
                deleter.recycle(&c.path)
            } else {
                walker::clear_readonly(Path::new(&c.path), &m);
                deleter.delete(&c.path)
            };
            match done {
                Ok(()) => {
                    result.deleted += 1;
                    result.freed += entry.size;
                    if let Some(p) = parent(&c.path) {
                        touched.insert(&p);
                    }
                }
                Err(e) => result.error(format!("{}: {e}", c.path)), // thường là file đang mở
            }
        }
        if rp.rule.delete_empty_directories {
            for root in &rp.roots {
                delete_empty_dirs(root, root, rp.rule.min_age_days, now, &mut touched);
            }
        }
    }
    result
}

fn has_reparse_ancestor(path: &str, root: &str) -> bool {
    let mut d = parent(path);
    while let Some(dir) = d {
        if !is_under(&dir, root) {
            break;
        }
        if std::fs::symlink_metadata(&dir).is_ok_and(|m| walker::is_reparse(&m)) {
            return true;
        }
        d = parent(&dir);
    }
    false
}

/// Xoá thư mục con rỗng từ dưới lên; giữ lại thư mục gốc và thư mục vừa mới tạo.
fn delete_empty_dirs(dir: &str, root: &str, min_age_days: i32, now: Utc, touched: &mut CiSet) -> bool {
    let mut empty = true;
    for sub in walker::directories(dir) {
        empty &= delete_empty_dirs(&sub, root, min_age_days, now, touched);
    }
    if !empty || same_path(dir, root) {
        return false;
    }
    let (Ok(m), Ok(mut rd)) = (std::fs::symlink_metadata(dir), std::fs::read_dir(dir)) else { return false };
    if rd.next().is_some() {
        return false;
    }
    let modified = m.modified().map(Utc::from).unwrap_or(now);
    if !touched.contains(dir) && (now - modified).num_seconds() < min_age_days as i64 * 86400 {
        return false;
    }
    let ok = std::fs::remove_dir(dir).is_ok();
    if ok && let Some(p) = parent(dir) {
        touched.insert(&p);
    }
    ok
}
