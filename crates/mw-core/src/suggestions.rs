//! Quét các thư mục người dùng chọn và đưa ra GỢI Ý dọn. Không bao giờ tự xoá: người dùng tick chọn trên giao diện.
use crate::Utc;
use crate::util::*;
use crate::walker::{self, FileEntry};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Read;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SuggestionKind {
    Stale,
    LargeFile,
    OldInstaller,
    Duplicate,
}

#[derive(Clone, Debug)]
pub struct FileSuggestion {
    pub path: String,
    pub size: i64,
    pub last_used: Utc,
    pub kind: SuggestionKind,
    pub score: f64,
    pub group: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct SuggestionOptions {
    pub stale_days: i32,
    /// Bỏ qua file nhỏ hơn ngần này khi xét "lâu không dùng".
    pub stale_min_bytes: i64,
    pub large_file_bytes: i64,
    pub old_installer_days: i32,
    pub duplicate_min_bytes: i64,
    /// Windows có cập nhật LastAccess không (NtfsDisableLastAccessUpdate). false → chỉ dùng LastWrite.
    pub last_access_reliable: bool,
    pub installer_extensions: Vec<String>,
    /// Tên thư mục bỏ qua khi quét (so khớp tên, không phân biệt hoa thường).
    pub skip_directory_names: Vec<String>,
}

impl Default for SuggestionOptions {
    fn default() -> Self {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect();
        SuggestionOptions {
            stale_days: 180,
            stale_min_bytes: 1 << 20,
            large_file_bytes: 500 << 20,
            old_installer_days: 30,
            duplicate_min_bytes: 1 << 20,
            last_access_reliable: true,
            installer_extensions: v(&[".exe", ".msi", ".iso", ".zip", ".rar", ".7z"]),
            skip_directory_names: v(&[
                "AppData", "Windows", "Program Files", "Program Files (x86)", "ProgramData", "$Recycle.Bin",
                "System Volume Information", "node_modules", ".git",
            ]),
        }
    }
}

pub fn last_used(f: &FileEntry, opt: &SuggestionOptions) -> Utc {
    if opt.last_access_reliable && f.accessed > f.modified { f.accessed } else { f.modified }
}

/// Điểm ưu tiên: file càng cũ và càng lớn càng đáng dọn.
fn score(age_days: f64, size: i64) -> f64 {
    age_days.max(1.0) / 30.0 * (size as f64 / 1048576.0 + 1.0 + 1e-9).log10()
}

pub fn scan(roots: &[String], opt: &SuggestionOptions, now: Utc, progress: &dyn Fn(&str), ct: &Cancel) -> Vec<FileSuggestion> {
    let skip = CiSet::new(&opt.skip_directory_names);
    let downloads = join(&env(if cfg!(windows) { "USERPROFILE" } else { "HOME" }), "Downloads");
    let mut all = vec![];
    for root in roots {
        progress(root);
        walker::for_each_file(root, true, &|n| skip.contains(n), ct, &mut |f| all.push(f));
    }
    let mut result = vec![];
    let mut add = |f: &FileEntry, kind, group| {
        let used = last_used(f, opt);
        let age = (now - used).num_seconds() as f64 / 86400.0;
        result.push(FileSuggestion { path: f.path.clone(), size: f.size, last_used: used, kind, score: score(age, f.size), group });
    };
    for f in &all {
        let age = (now - last_used(f, opt)).num_seconds() as f64 / 86400.0;
        if age >= opt.old_installer_days as f64 && contains_ci(&opt.installer_extensions, &extension(&f.path)) && is_under(&f.path, &downloads) {
            add(f, SuggestionKind::OldInstaller, None);
        } else if f.size >= opt.stale_min_bytes && age >= opt.stale_days as f64 {
            add(f, SuggestionKind::Stale, None);
        } else if f.size >= opt.large_file_bytes {
            add(f, SuggestionKind::LargeFile, None);
        }
    }
    all.retain(|f| f.size >= opt.duplicate_min_bytes);
    for (hash, group) in find_duplicates(all, ct) {
        // Giữ bản dùng gần nhất, gợi ý xoá các bản còn lại.
        let keep = group.iter().max_by_key(|f| last_used(f, opt)).map(|f| f.path.clone());
        for f in group.iter().filter(|f| Some(&f.path) != keep.as_ref()) {
            add(f, SuggestionKind::Duplicate, Some(hash[..12].to_string()));
        }
    }
    result.sort_by(|a, b| b.score.total_cmp(&a.score));
    result
}

const HEAD_BYTES: u64 = 64 * 1024;

/// Lọc theo kích thước → hash 64 KB đầu → hash toàn bộ, để không phải đọc hết mọi file.
pub fn find_duplicates(files: Vec<FileEntry>, ct: &Cancel) -> Vec<(String, Vec<FileEntry>)> {
    fn group<K: std::hash::Hash + Eq>(files: Vec<FileEntry>, key: impl Fn(&FileEntry) -> Option<K>) -> Vec<(K, Vec<FileEntry>)> {
        let mut m: HashMap<K, Vec<FileEntry>> = HashMap::new();
        for f in files {
            if let Some(k) = key(&f) {
                m.entry(k).or_default().push(f);
            }
        }
        m.into_iter().filter(|(_, v)| v.len() > 1).collect()
    }
    let mut out = vec![];
    for (size, same_size) in group(files, |f| Some(f.size)) {
        for (head, same_head) in group(same_size, |f| if ct.is_set() { None } else { hash_file(&f.path, HEAD_BYTES) }) {
            if size as u64 <= HEAD_BYTES {
                out.push((head, same_head));
            } else {
                out.extend(group(same_head, |f| if ct.is_set() { None } else { hash_file(&f.path, u64::MAX) }));
            }
        }
    }
    out
}

fn hash_file(path: &str, max: u64) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?.take(max);
    let mut sha = Sha256::new();
    let mut buf = vec![0u8; 81920];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        sha.update(&buf[..n]);
    }
    Some(sha.finalize().iter().map(|b| format!("{b:02X}")).collect())
}
