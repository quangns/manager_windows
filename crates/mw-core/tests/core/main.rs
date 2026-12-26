//! Test logic lõi (chạy được trên Linux, dùng symlink thay junction).
mod files;
mod health;
mod load;
mod logic;
mod relocation;
mod storage;
mod tab_sleep;
mod tools;

use mw_core::Utc;
use mw_core::util::Cancel;
use std::path::{Path, PathBuf};

pub fn at(y: i32, mo: u32, d: u32, h: u32) -> Utc {
    chrono::NaiveDate::from_ymd_opt(y, mo, d).unwrap().and_hms_opt(h, 0, 0).unwrap().and_utc()
}

pub fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

pub fn ct() -> Cancel {
    Cancel::default()
}

/// Thư mục tạm tự xoá sau test.
pub struct TempDir(pub PathBuf);

impl TempDir {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!("mwtest-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
    pub fn path(&self) -> String {
        self.0.to_string_lossy().into()
    }
    pub fn dir(&self, rel: &str) -> String {
        let p = self.0.join(rel);
        std::fs::create_dir_all(&p).unwrap();
        p.to_string_lossy().into()
    }
    pub fn file(&self, rel: &str, size: usize, modified: Option<Utc>) -> String {
        self.filled(rel, size, modified, 0)
    }
    pub fn filled(&self, rel: &str, size: usize, modified: Option<Utc>, fill: u8) -> String {
        let p = self.0.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, vec![fill; size]).unwrap();
        if let Some(t) = modified {
            touch(&p, t);
        }
        p.to_string_lossy().into()
    }
}

pub fn touch(p: impl AsRef<Path>, t: Utc) {
    let t: std::time::SystemTime = t.into();
    let f = std::fs::File::open(p).unwrap();
    f.set_times(std::fs::FileTimes::new().set_modified(t).set_accessed(t)).unwrap();
}

pub fn exists(p: impl AsRef<Path>) -> bool {
    p.as_ref().exists()
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = mw_core::walker::delete_tree(&self.path());
    }
}
