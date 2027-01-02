//! Phần dùng chung của tiến trình chạy ngầm và tiến trình cửa sổ: nơi lưu dữ liệu, cấu hình, cơ sở dữ liệu, luật, tên app.
use mw_core::cleanup::{self, CleanupPlan, CleanupResult, CleanupRule, RuleRisk, RuleScope};
use mw_core::config::{self, AppConfig, location};
use mw_core::leftovers::{self, LeftoverGroup};
use mw_core::relocation::{self, AppProfile};
use mw_core::storage::{CleanupRun, Database};
use mw_core::tools::CaptureOptions;
use mw_core::util::*;
use mw_core::{Utc, hibernation, i18n, log};
use mw_win::windows::core::w;
use mw_win::{files, instance, process, reg, sys};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub struct Host {
    pub default_dir: String,
    pub dir: String,
    pub portable: bool,
    config: RwLock<Arc<AppConfig>>,
    pub db: Database,
}

pub fn exe() -> String {
    std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn exe_dir() -> String {
    parent(&exe()).unwrap_or_default()
}

/// Bản portable build với cờ `portable`; vẫn nhận file portable.txt cạnh exe của các bản portable cũ.
pub fn is_portable() -> bool {
    cfg!(feature = "portable") || PathBuf::from(exe_dir()).join("portable.txt").exists()
}

pub fn edition_label() -> String {
    format!("v{VERSION} · {}", i18n::t(if is_portable() { "Edition_Portable" } else { "Edition_Installed" }))
}

pub fn local_dir() -> String {
    join(&env("LOCALAPPDATA"), "ManagerWindows")
}

fn default_dir(portable: bool) -> String {
    if portable {
        let dir = join(&exe_dir(), "data");
        let probe = join(&dir, ".write-test");
        // Giải nén vào chỗ không ghi được (Program Files, ổ chỉ đọc) thì dùng thư mục của người dùng.
        if std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&probe, "")).is_ok() {
            let _ = std::fs::remove_file(probe);
            return dir;
        }
    }
    local_dir()
}

impl Host {
    /// `agent`: tiến trình chạy ngầm, là nơi duy nhất dọn dữ liệu cũ và đặt tự chạy cùng Windows.
    pub fn open(agent: bool) -> Result<Host, String> {
        let _ = cleanup::KNOWN_FOLDERS.set(files::personal_folders());
        let portable = is_portable();
        let default_dir = default_dir(portable);
        // Người dùng có thể đã đổi nơi lưu dữ liệu (Cài đặt > Dữ liệu): đọc file trỏ ở thư mục mặc định.
        let (dir, old) = location::resolve(&default_dir);
        std::fs::create_dir_all(&dir).map_err(|e| format!("{dir}: {e}"))?;
        log::set_dir(join(&dir, "logs"));
        if let Some(old) = old.filter(|o| agent && !same_path(o, &dir)) {
            // Lần chạy đầu sau khi chuyển: app cũ đã thoát nên xoá được dữ liệu ở thư mục cũ.
            location::cleanup(&old);
            location::clear_cleanup(&default_dir);
            log::info("data", format!("đã chuyển dữ liệu sang {dir}, dọn {old}"));
        }
        let path = PathBuf::from(join(&dir, "config.json"));
        let first_run = !path.exists();
        let mut c = config::load(&path);
        // Bản portable không tự chạy cùng Windows khi chưa được người dùng bật.
        if first_run && portable {
            c.start_with_windows = false;
            let _ = config::save(&path, &c);
        }
        let db = Database::open(&join(&dir, "data.db")).map_err(|e| format!("{dir}\\data.db: {e}"))?;
        let host = Host { default_dir, dir, portable, config: RwLock::new(Arc::new(c)), db };
        host.apply_language();
        Ok(host)
    }

    pub fn config(&self) -> Arc<AppConfig> {
        self.config.read().unwrap().clone()
    }

    fn config_path(&self) -> PathBuf {
        PathBuf::from(join(&self.dir, "config.json"))
    }

    /// Đọc lại file (tiến trình kia vừa sửa).
    pub fn reload(&self) {
        let c = config::load(&self.config_path());
        *self.config.write().unwrap() = Arc::new(c);
        self.apply_language();
    }

    /// Sửa cấu hình: luôn sửa trên bản mới nhất trong file, vì cửa sổ và phần chạy ngầm cùng ghi file này.
    pub fn update(&self, f: impl FnOnce(&mut AppConfig)) -> Result<(), String> {
        let path = self.config_path();
        let run = || {
            let mut c = if path.exists() { config::load(&path) } else { (*self.config()).clone() };
            f(&mut c);
            let saved = config::save(&path, &c).map_err(|e| e.to_string());
            // Không ghi được đĩa thì lần chạy này vẫn dùng lựa chọn mới.
            *self.config.write().unwrap() = Arc::new(c);
            saved
        };
        instance::with_mutex(w!(r"Local\ManagerWindows.Config"), 5000, run).unwrap_or_else(|| Err("config.json đang bận".into())).inspect_err(|e| log::error("config", e))
    }

    pub fn apply_language(&self) {
        i18n::set_language(&self.config().language, &sys::ui_language());
    }

    pub fn apply_autostart(&self) {
        if let Err(e) = reg::set_autostart(&exe(), self.config().start_with_windows) {
            log::error("autostart", e.message());
        }
    }

    pub fn rules(&self) -> Vec<CleanupRule> {
        let text = beside("cleanup-rules.json").unwrap_or_else(|| include_str!("../../../rules/cleanup-rules.json").into());
        cleanup::parse_rules(&text).unwrap_or_else(|e| {
            log::error("rules", e);
            vec![]
        })
    }

    pub fn profiles(&self) -> Vec<AppProfile> {
        let text = beside("app-profiles.json").unwrap_or_else(|| include_str!("../../../rules/app-profiles.json").into());
        relocation::parse_profiles(&text).unwrap_or_else(|e| {
            log::error("rules", e);
            vec![]
        })
    }

    pub fn rule_enabled(&self, r: &CleanupRule) -> bool {
        self.config().cleanup.enabled_rule_ids.as_ref().map_or(r.enabled_by_default, |ids| ids.contains(&r.id))
    }

    /// Luật được dọn tự động: của người dùng, đang bật, không phải loại cần xem lại.
    pub fn auto_rules(&self) -> Vec<CleanupRule> {
        self.rules().into_iter().filter(|r| r.scope == RuleScope::User && r.risk != RuleRisk::Review && self.rule_enabled(r)).collect()
    }

    pub fn clean(&self, plan: &CleanupPlan, trigger: &str, ct: &Cancel) -> CleanupResult {
        let started = now();
        let r = cleanup::execute(plan, started, &files::Shell, ct);
        let run = CleanupRun { started, finished: now(), trigger: trigger.into(), freed: r.freed, deleted: r.deleted, failed: r.failed };
        if let Err(e) = self.db.add_cleanup_run(&run) {
            log::error("cleanup", e);
        }
        log::info("cleanup", format!("{trigger}: giải phóng {}, xoá {}, lỗi {}", r.freed, r.deleted, r.failed));
        r
    }

    /// App được chạy nền thoải mái: chat, mail, VPN, bộ gõ, nhạc (mặc định) và danh sách "không bao giờ ngủ" của người dùng.
    pub fn never_stop(&self) -> CiSet {
        CiSet::new(hibernation::DEFAULT_EXCLUDED.iter().map(|s| s.to_string()).chain(self.config().hibernation.excluded.iter().cloned()))
    }

    /// Tìm tiến trình sót. App đang ngủ đông bị tạm dừng nên trông như "không phản hồi": không đưa vào danh sách.
    pub fn leftovers(&self, last_window: &HashMap<String, Utc>, asleep: &CiSet) -> Vec<LeftoverGroup> {
        let all = process::proc_infos();
        let mut v = leftovers::detect(&all, sys::session(), std::process::id(), now(), &self.config().leftovers, sys::windows_dir(), Some(last_window), &self.never_stop());
        v.retain(|g| !asleep.contains(&g.name));
        v
    }
}

/// Nơi lưu ảnh chụp màn hình.
pub fn capture_folder(o: &CaptureOptions) -> PathBuf {
    match o.save_folder.trim() {
        "" => PathBuf::from(files::pictures()).join("Manager Windows"),
        s => PathBuf::from(expand_env(s)),
    }
}

fn beside(file: &str) -> Option<String> {
    std::fs::read_to_string(PathBuf::from(exe_dir()).join("rules").join(file)).ok()
}

/// Tên dễ đọc từ thông tin phiên bản của exe ("Google Chrome", "Microsoft Excel"), nhớ theo đường dẫn.
pub fn describe(name: &str, path: Option<&str>) -> String {
    static CACHE: Mutex<Option<HashMap<String, Option<String>>>> = Mutex::new(None);
    let Some(path) = path else { return name.into() };
    let key = path.to_lowercase();
    let known = CACHE.lock().unwrap().get_or_insert_default().get(&key).cloned();
    // Đọc file ngoài khoá: luồng giao diện không phải chờ luồng nền đang đọc ổ đĩa.
    let d = known.unwrap_or_else(|| {
        let d = files::description(path);
        CACHE.lock().unwrap().get_or_insert_default().insert(key, d.clone());
        d
    });
    d.unwrap_or_else(|| name.into())
}
