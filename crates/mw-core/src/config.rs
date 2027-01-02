//! Cấu hình của app (config.json, cùng định dạng với bản .NET) và nơi lưu dữ liệu.
use crate::excel::ExcelOptions;
use crate::hibernation::HibernationOptions;
use crate::leftovers::LeftoverOptions;
use crate::load_history::LoadHistoryOptions;
use crate::priority::PriorityOptions;
use crate::processes::MonitorOptions;
use crate::schedule::{Schedule, local_time};
use crate::suggestions::SuggestionOptions;
use crate::tab_sleep::TabSleepOptions;
use crate::tools::ToolsOptions;
use crate::util::*;
use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::{fs, io};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct CleanupConfig {
    pub schedule: Schedule,
    /// None = dùng `enabled_by_default` của từng luật.
    pub enabled_rule_ids: Option<Vec<String>>,
    #[serde(with = "local_time")]
    pub last_run_local: Option<NaiveDateTime>,
    pub suggestion_roots: Vec<String>,
    /// Ổ người dùng đã bỏ tick trong "Gợi ý dọn file" ("D:"); ổ khác ổ Windows mặc định được quét.
    pub suggestion_skipped_drives: Vec<String>,
    pub suggestions: SuggestionOptions,
}

impl Default for CleanupConfig {
    fn default() -> Self {
        CleanupConfig {
            schedule: Default::default(),
            enabled_rule_ids: None,
            last_run_local: None,
            suggestion_roots: ["Downloads", "Desktop", "Documents", "Videos"].map(|d| format!("%USERPROFILE%\\{d}")).to_vec(),
            suggestion_skipped_drives: vec![],
            suggestions: Default::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct RelocationConfig {
    pub default_target_root: String,
    pub backup_keep_days: i32,
    pub unknown_folder_min_mb: i32,
}

impl Default for RelocationConfig {
    fn default() -> Self {
        RelocationConfig { default_target_root: "D:\\AppDataMoved".into(), backup_keep_days: 7, unknown_folder_min_mb: 1024 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct UsageConfig {
    pub enabled: bool,
    pub sample_seconds: i32,
    pub idle_seconds: i32,
    pub retention_days: i32,
}

impl Default for UsageConfig {
    fn default() -> Self {
        UsageConfig { enabled: true, sample_seconds: 2, idle_seconds: 120, retention_days: 90 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct AppConfig {
    /// "auto" (theo Windows), "vi" hoặc "en".
    pub language: String,
    /// "auto" (theo Windows), "light" hoặc "dark".
    pub theme: String,
    pub start_with_windows: bool,
    pub cleanup: CleanupConfig,
    pub relocation: RelocationConfig,
    pub usage: UsageConfig,
    pub priority: PriorityOptions,
    pub excel: ExcelOptions,
    pub monitor: MonitorOptions,
    pub load_history: LoadHistoryOptions,
    pub leftovers: LeftoverOptions,
    pub hibernation: HibernationOptions,
    pub tab_sleep: TabSleepOptions,
    pub tools: ToolsOptions,
}

impl Default for AppConfig {
    fn default() -> Self {
        AppConfig {
            language: "auto".into(),
            theme: "auto".into(),
            start_with_windows: true,
            cleanup: Default::default(),
            relocation: Default::default(),
            usage: Default::default(),
            priority: Default::default(),
            excel: Default::default(),
            monitor: Default::default(),
            load_history: Default::default(),
            leftovers: Default::default(),
            hibernation: Default::default(),
            tab_sleep: Default::default(),
            tools: Default::default(),
        }
    }
}

/// Đọc cấu hình; mục nào sai kiểu thì chỉ mục đó về mặc định, không mất các mục khác.
fn lenient(mut v: Value) -> AppConfig {
    if let Ok(c) = AppConfig::deserialize(&v) {
        return c;
    }
    if let Value::Object(m) = &mut v {
        let keys: Vec<String> = m.keys().cloned().collect();
        for k in keys {
            let one = Value::Object([(k.clone(), m[&k].clone())].into_iter().collect());
            if AppConfig::deserialize(&one).is_err() {
                crate::log::error("config", format!("Bỏ qua mục {k} không hợp lệ"));
                m.remove(&k);
            }
        }
    }
    AppConfig::deserialize(&v).unwrap_or_default()
}

pub fn load(path: &Path) -> AppConfig {
    let mut c = match fs::read_to_string(path) {
        Err(_) => AppConfig::default(),
        Ok(s) => match serde_json::from_str(s.trim_start_matches('\u{feff}')) {
            Ok(v) => lenient(v),
            Err(_) => {
                // File cấu hình hỏng: giữ lại để xem, dùng mặc định.
                let _ = fs::copy(path, path.with_extension("json.broken"));
                AppConfig::default()
            }
        },
    };
    c.hibernation.upgrade();
    c
}

pub fn save(path: &Path, c: &AppConfig) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    fs::write(&tmp, serde_json::to_string_pretty(c)?)?;
    fs::rename(&tmp, path)
}

/// Nơi lưu dữ liệu đổi được. Thư mục mặc định giữ file trỏ `data-location.json` ghi thư mục mới.
pub mod location {
    use super::*;

    const POINTER: &str = "data-location.json";
    /// Dữ liệu được chuyển khi đổi nơi lưu (data.db chép riêng bằng SQLite backup).
    const FILES: [&str; 2] = ["config.json", "hibernated.json"];
    const DB_FILES: [&str; 3] = ["data.db", "data.db-wal", "data.db-shm"];

    #[derive(Default, Serialize, Deserialize)]
    #[serde(default, rename_all = "PascalCase")]
    struct Pointer {
        data_dir: Option<String>,
        /// Thư mục cũ cần dọn ở lần chạy sau (khi app không còn mở file trong đó).
        cleanup_dir: Option<String>,
    }

    fn pointer_path(default_dir: &str) -> PathBuf {
        Path::new(default_dir).join(POINTER)
    }

    fn read(default_dir: &str) -> Pointer {
        fs::read_to_string(pointer_path(default_dir)).ok().and_then(|s| serde_json::from_str(s.trim_start_matches('\u{feff}')).ok()).unwrap_or_default()
    }

    /// (thư mục dữ liệu đang dùng, thư mục cũ cần dọn). Thư mục được trỏ tới không còn (ổ rút ra, bị xoá) thì quay về
    /// mặc định thay vì tạo dữ liệu mới ở chỗ lạ.
    pub fn resolve(default_dir: &str) -> (String, Option<String>) {
        let p = read(default_dir);
        match p.data_dir.filter(|d| !d.is_empty() && !same_path(d, default_dir)) {
            None => (default_dir.into(), p.cleanup_dir),
            Some(d) if Path::new(&d).is_dir() && is_writable(&d) => (d, p.cleanup_dir),
            Some(_) => (default_dir.into(), None),
        }
    }

    /// Ghi nơi lưu mới (None hoặc trùng mặc định = dùng mặc định).
    pub fn set(default_dir: &str, data_dir: Option<&str>, cleanup_dir: Option<&str>) -> io::Result<()> {
        fs::create_dir_all(default_dir)?;
        let p = Pointer { data_dir: data_dir.filter(|d| !same_path(d, default_dir)).map(full_path), cleanup_dir: cleanup_dir.map(String::from) };
        if p.data_dir.is_none() && p.cleanup_dir.is_none() {
            let _ = fs::remove_file(pointer_path(default_dir));
            return Ok(());
        }
        fs::write(pointer_path(default_dir), serde_json::to_string_pretty(&p)?)
    }

    /// Đã dọn thư mục cũ: bỏ ghi chú dọn trong file trỏ.
    pub fn clear_cleanup(default_dir: &str) {
        let p = read(default_dir);
        if p.cleanup_dir.is_some() {
            let _ = set(default_dir, p.data_dir.as_deref(), None);
        }
    }

    /// Kiểm tra thư mục đích; trả khoá chuỗi lỗi nếu không dùng được.
    pub fn validate(target: &str, current: &str) -> Result<(), &'static str> {
        if target.trim().is_empty() || !Path::new(target).is_absolute() {
            return Err("Data_Invalid");
        }
        if same_path(target, current) {
            return Err("Data_Same");
        }
        if is_under(target, current) || is_under(current, target) {
            return Err("Data_Nested");
        }
        if fs::create_dir_all(target).is_err() || !is_writable(target) {
            return Err("Data_NotWritable");
        }
        Ok(())
    }

    /// Thư mục đích đã có dữ liệu của app chưa.
    pub fn has_data(dir: &str) -> bool {
        Path::new(dir).join("config.json").exists()
    }

    /// Chép file dữ liệu (trừ cơ sở dữ liệu) và thư mục log sang thư mục mới, ghi đè.
    pub fn copy_files(from: &str, to: &str) -> io::Result<()> {
        let (from, to) = (Path::new(from), Path::new(to));
        fs::create_dir_all(to)?;
        for f in FILES {
            if from.join(f).exists() {
                fs::copy(from.join(f), to.join(f))?;
            }
        }
        if let Ok(rd) = fs::read_dir(from.join("logs")) {
            fs::create_dir_all(to.join("logs"))?;
            for e in rd.flatten() {
                let _ = fs::copy(e.path(), to.join("logs").join(e.file_name())); // file log đang ghi dở: bỏ qua
            }
        }
        Ok(())
    }

    /// Xoá dữ liệu của app ở thư mục cũ (chỉ các file của app, không đụng file khác và file trỏ).
    pub fn cleanup(dir: &str) {
        let d = Path::new(dir);
        for f in FILES.iter().chain(&DB_FILES) {
            let _ = fs::remove_file(d.join(f));
        }
        let _ = fs::remove_dir_all(d.join("logs"));
        let _ = fs::remove_dir(d); // chỉ xoá được khi đã rỗng
    }

    fn is_writable(dir: &str) -> bool {
        let probe = Path::new(dir).join(format!(".write-test-{}", std::process::id()));
        fs::write(&probe, "").and_then(|()| fs::remove_file(&probe)).is_ok()
    }
}
