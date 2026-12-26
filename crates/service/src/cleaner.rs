//! Dọn các thư mục rác cấp hệ thống (luật có Scope=System). Luật đọc từ thư mục cài đặt, người dùng thường không sửa được.
use chrono::Local;
use mw_core::cleanup::{self, CleanupRule, RuleScope};
use mw_core::ipc::{CleanupDone, RuleEstimate};
use mw_core::schedule::Schedule;
use mw_core::storage::{CleanupRun, Database};
use mw_core::util::{Cancel, contains_ci, now};
use mw_core::log;
use mw_win::{files, policies, sys};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

/// `service.json`: lịch dọn rác hệ thống, quản trị viên có thể sửa.
#[derive(Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Config {
    pub schedule: Schedule,
    pub enabled_rule_ids: Option<Vec<String>>,
    #[serde(with = "mw_core::schedule::local_time")]
    pub last_run_local: Option<chrono::NaiveDateTime>,
    /// Chỉ để đọc dữ liệu v0.11.0: nay lưu ở browser-policies.json (dùng chung với bản portable).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser_policy_owned: Option<policies::Owned>,
}

impl Default for Config {
    fn default() -> Self {
        // Dịch vụ không đo được thời gian rảnh của người dùng: chỉ xét lịch và nguồn điện.
        Config { schedule: Schedule { require_idle_minutes: 0, ..Default::default() }, enabled_rule_ids: None, last_run_local: None, browser_policy_owned: None }
    }
}

pub struct Cleaner {
    config_file: String,
    db: Arc<Database>,
    busy: Mutex<()>,
}

impl Cleaner {
    pub fn new(dir: String, db: Arc<Database>) -> Self {
        Cleaner { config_file: format!("{dir}\\service.json"), db, busy: Mutex::new(()) }
    }

    pub fn load(&self) -> Config {
        let text = std::fs::read_to_string(&self.config_file).unwrap_or_default();
        serde_json::from_str(&cleanup::strip_json_comments(text.trim_start_matches('\u{feff}'))).unwrap_or_default()
    }

    pub fn save(&self, c: &Config) {
        let r = serde_json::to_string_pretty(c).map_err(|e| e.to_string()).and_then(|s| std::fs::write(&self.config_file, s).map_err(|e| e.to_string()));
        if let Err(e) = r {
            log::error("config", e);
        }
    }

    fn rules() -> Vec<CleanupRule> {
        let beside = std::env::current_exe().ok().and_then(|e| std::fs::read_to_string(e.parent()?.join(r"rules\cleanup-rules.json")).ok());
        let text = beside.unwrap_or_else(|| include_str!("../../../rules/cleanup-rules.json").into());
        let all = cleanup::parse_rules(&text).unwrap_or_else(|e| {
            log::error("rules", e);
            vec![]
        });
        all.into_iter().filter(|r| r.scope == RuleScope::System).collect()
    }

    pub fn preview(&self) -> Vec<RuleEstimate> {
        cleanup::plan(&Self::rules(), now(), &files::Shell, &Cancel::default())
            .rules
            .iter()
            .map(|r| RuleEstimate { rule_id: r.rule.id.clone(), bytes: r.bytes, files: r.files.len() as i64 })
            .collect()
    }

    /// `ids` None: chạy các luật bật sẵn. Id lạ thì từ chối cả lệnh.
    pub fn run(&self, ids: Option<&[String]>, trigger: &str, ct: &Cancel) -> Result<CleanupDone, String> {
        let all = Self::rules();
        let unknown: Vec<&str> = ids.unwrap_or_default().iter().filter(|i| !all.iter().any(|r| r.id == **i)).map(String::as_str).collect();
        if !unknown.is_empty() {
            return Err(format!("Luật không hợp lệ: {}", unknown.join(", ")));
        }
        let selected: Vec<CleanupRule> = all.into_iter().filter(|r| ids.map_or(r.enabled_by_default, |i| contains_ci(i, &r.id))).collect();
        let _one = self.busy.lock().unwrap();
        let started = now();
        let r = cleanup::execute(&cleanup::plan(&selected, started, &files::Shell, ct), now(), &files::Shell, ct);
        let run = CleanupRun { started, finished: now(), trigger: trigger.into(), freed: r.freed, deleted: r.deleted, failed: r.failed };
        if let Err(e) = self.db.add_cleanup_run(&run) {
            log::error("cleanup", e);
        }
        log::info("cleanup", format!("dọn rác hệ thống ({trigger}): {} byte, xoá {}, lỗi {}", r.freed, r.deleted, r.failed));
        Ok(CleanupDone { freed_bytes: r.freed, deleted: r.deleted, failed: r.failed })
    }

    pub fn run_if_due(&self, ct: &Cancel) {
        let mut c = self.load();
        let t = Local::now().naive_local();
        if !c.schedule.is_due(c.last_run_local, t, f64::MAX, sys::on_battery()) {
            return;
        }
        match self.run(c.enabled_rule_ids.as_deref(), "schedule", ct) {
            Ok(_) => {
                c.last_run_local = Some(t);
                self.save(&c);
            }
            Err(e) => log::error("cleanup", e),
        }
    }
}
