//! Logic thuần của Manager Windows: không gọi Win32 nên build và test được trên Linux.
pub mod cleanup;
pub mod config;
pub mod disk_usage;
pub mod excel;
pub mod health;
pub mod hibernation;
pub mod i18n;
pub mod ipc;
pub mod lag;
pub mod leftovers;
pub mod load_history;
pub mod log;
pub mod priority;
pub mod processes;
pub mod relocation;
pub mod restart;
pub mod schedule;
pub mod storage;
pub mod suggestions;
pub mod tab_sleep;
pub mod thermal;
pub mod tools;
pub mod usage;
pub mod util;
pub mod walker;

pub type Utc = chrono::DateTime<chrono::Utc>;
