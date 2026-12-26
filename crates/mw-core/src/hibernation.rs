//! Quyết định app nào được cho ngủ đông.
use crate::Utc;
use crate::priority::is_protected;
use crate::util::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct HibernationOptions {
    /// Mặc định tắt: tạm dừng app là can thiệp sâu, người dùng tự bật.
    pub enabled: bool,
    /// App không được dùng (không ở cửa sổ trước) quá ngần này phút thì cho ngủ đông.
    pub idle_minutes: i32,
    /// Chỉ cho ngủ app mà mọi cửa sổ đang thu nhỏ (an toàn hơn: không đóng băng cửa sổ đang nhìn thấy).
    pub only_minimized: bool,
    /// App dùng ít RAM hơn ngần này thì không đáng cho ngủ.
    pub min_ram_mb: i32,
    /// App còn đang làm việc (CPU tổng các tiến trình ≥ ngần này %) thì không cho ngủ.
    pub max_cpu_percent: f64,
    /// App còn đang đọc ghi (≥ ngần này KB/s, vd. đang tải file) thì không cho ngủ.
    pub max_io_kb_per_sec: i32,
    /// Không bao giờ cho ngủ: app nhắn tin/gọi (sẽ không nhận tin), mail, điều khiển từ xa (máy khác sẽ mất kết nối),
    /// VPN, bộ gõ (ngủ là không gõ được tiếng Việt), nhạc/video, tải file, ghi hình.
    pub excluded: Vec<String>,
    /// Phiên bản bộ mặc định đã gộp vào `excluded` (cấu hình cũ không có trường này = 0).
    pub defaults_version: i32,
}

pub const CURRENT_DEFAULTS: i32 = 2;

#[rustfmt::skip]
pub const DEFAULT_EXCLUDED: &[&str] = &[
    // Chat, gọi, họp
    "Zalo", "ZaloCall", "Telegram", "Teams", "ms-teams", "Skype", "lync", "Slack", "Discord", "Viber", "WeChat", "Weixin",
    "WhatsApp", "WhatsApp.Root", "Messenger", "Signal", "LINE", "KakaoTalk", "Lark", "Feishu", "Mattermost", "Element",
    "Rocket.Chat", "Ferdium", "Rambox", "Zoom", "CiscoCollabHost", "atmgr",
    // Mail
    "OUTLOOK", "olk", "HxOutlook", "HxTsr", "thunderbird", "MailClient", "Mailbird", "Spark", "BlueMail", "Postbox",
    // Điều khiển từ xa
    "mstsc", "msrdc", "AnyDesk", "TeamViewer", "TeamViewer_Service", "UltraViewer_Desktop", "UltraViewer_Service",
    "DeskIn", "DeskInService", "ToDesk", "ToDesk_Service", "rustdesk", "parsecd", "remoting_host", "SRManager", "SRStreamer",
    "strwinclt", "vncviewer", "vncserver", "winvnc", "tvnserver", "Radmin", "rserver3", "mRemoteNG", "RDCMan",
    // VPN
    "tailscale-ipn", "tailscaled", "openvpn-gui", "openvpn", "OpenVPNConnect", "wireguard", "zerotier_desktop_ui",
    "zerotier-one_x64", "FortiClient", "FortiTray", "vpnui", "csc_ui", "Cloudflare WARP", "warp-svc", "ProtonVPN",
    "NordVPN", "expressvpn", "Pulse", "PanGPA", "SoftEther VPN Client Manager", "Hamachi-2-ui",
    // Bộ gõ tiếng Việt và IME của Windows
    "UniKeyNT", "UniKey", "EVKey", "EVKey64", "EVKey32", "OpenKey", "OpenKey64", "OpenKey32", "GoTiengViet", "VietKey",
    "LabanKey", "ctfmon", "TextInputHost",
    // Nhạc/video, tải file, ghi hình
    "Spotify", "vlc", "wmplayer", "PotPlayerMini64", "Music.UI", "IDMan", "obs64", "ShareX",
];

/// Bộ mặc định đến v0.5.1 (DefaultsVersion 0/1).
#[rustfmt::skip]
const DEFAULTS_V1: &[&str] = &[
    "Zalo", "ZaloCall", "Telegram", "Teams", "ms-teams", "Skype", "Slack", "Discord", "Viber", "WeChat", "Weixin",
    "WhatsApp", "Messenger", "OUTLOOK", "thunderbird", "Spotify", "vlc", "wmplayer", "PotPlayerMini64", "Music.UI",
    "mstsc", "AnyDesk", "TeamViewer", "UltraViewer_Desktop", "openvpn-gui", "IDMan", "obs64", "ShareX",
];

impl Default for HibernationOptions {
    fn default() -> Self {
        HibernationOptions {
            enabled: false,
            idle_minutes: 15,
            only_minimized: false,
            min_ram_mb: 50,
            max_cpu_percent: 2.0,
            max_io_kb_per_sec: 200,
            excluded: DEFAULT_EXCLUDED.iter().map(|s| s.to_string()).collect(),
            defaults_version: 0,
        }
    }
}

/// Tên tiến trình chuẩn để so trùng: bỏ khoảng trắng thừa và đuôi ".exe".
pub fn normalize_name(name: &str) -> &str {
    strip_exe(name.trim().trim_matches('"'))
}

impl HibernationOptions {
    pub fn is_excluded(&self, name: &str) -> bool {
        contains_ci(&self.excluded, normalize_name(name))
    }

    /// Chuẩn hoá danh sách (bỏ tên rỗng, ".exe", tên trùng) và gộp app mới của bộ mặc định vào cấu hình cũ,
    /// đúng một lần cho mỗi phiên bản để không thêm lại app người dùng đã tự bỏ.
    pub fn upgrade(&mut self) {
        let old = std::mem::take(&mut self.excluded);
        let mut seen = CiSet::default();
        let added = DEFAULT_EXCLUDED.iter().filter(|n| self.defaults_version < 2 && !contains_ci(DEFAULTS_V1, n)).copied();
        for n in old.iter().map(|n| normalize_name(n)).chain(added) {
            if !n.is_empty() && seen.insert(n) {
                self.excluded.push(n.to_string());
            }
        }
        self.defaults_version = CURRENT_DEFAULTS;
    }
}

/// Một app (gộp theo tên tiến trình) tại thời điểm xét ngủ đông.
#[derive(Clone, Debug, Default)]
pub struct Candidate {
    pub name: String,
    pub pids: Vec<u32>,
    pub has_window: bool,
    pub all_minimized: bool,
    pub cpu: f64,
    pub io: f64,
    pub ram: i64,
    pub playing_audio: bool,
    pub owns_clipboard: bool,
    pub foreground: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Verdict {
    Hibernate,
    /// Đang ở cửa sổ trước hoặc mới dùng.
    InUse,
    /// Trong danh sách không cho ngủ.
    Excluded,
    /// Đang dùng CPU/ổ đĩa.
    Busy,
    PlayingAudio,
    OwnsClipboard,
    NotMinimized,
    TooSmall,
    /// Tiến trình chạy ngầm không có cửa sổ: không xét (dùng "Tiến trình sót").
    NoWindow,
    Protected,
    AlreadyAsleep,
}

pub fn decide(a: &Candidate, idle_seconds: i64, opt: &HibernationOptions, asleep: bool) -> Verdict {
    if asleep {
        Verdict::AlreadyAsleep
    } else if is_protected(&a.name) {
        Verdict::Protected
    } else if !a.has_window {
        Verdict::NoWindow
    } else if contains_ci(&opt.excluded, &a.name) {
        Verdict::Excluded
    } else if a.foreground || idle_seconds < opt.idle_minutes as i64 * 60 {
        Verdict::InUse
    } else if a.playing_audio {
        Verdict::PlayingAudio
    } else if a.owns_clipboard {
        Verdict::OwnsClipboard
    } else if a.cpu >= opt.max_cpu_percent || a.io >= opt.max_io_kb_per_sec as f64 * 1024.0 {
        Verdict::Busy
    } else if opt.only_minimized && !a.all_minimized {
        Verdict::NotMinimized
    } else if a.ram < (opt.min_ram_mb as i64) << 20 {
        Verdict::TooSmall
    } else {
        Verdict::Hibernate
    }
}

/// Các PID gốc cùng mọi tiến trình con cháu (vd. renderer của Chrome, tiến trình nền app tự mở).
pub fn with_descendants(roots: &[u32], parent_of: &HashMap<u32, u32>) -> HashSet<u32> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for (pid, parent) in parent_of {
        children.entry(*parent).or_default().push(*pid);
    }
    let mut all = HashSet::new();
    let mut stack = roots.to_vec();
    while let Some(pid) = stack.pop() {
        if pid != 0 && pid != 4 && all.insert(pid) {
            stack.extend(children.get(&pid).into_iter().flatten());
        }
    }
    all
}

/// Nhớ lần cuối mỗi app ở cửa sổ trước. App chưa từng thấy thì tính từ lúc bắt đầu theo dõi.
pub struct ActivityTracker {
    started: Utc,
    last: HashMap<String, Utc>,
}

impl ActivityTracker {
    pub fn new(started: Utc) -> Self {
        ActivityTracker { started, last: HashMap::new() }
    }
    pub fn mark(&mut self, name: &str, at: Utc) {
        self.last.insert(name.to_lowercase(), at);
    }
    pub fn last_active(&self, name: &str) -> Utc {
        self.last.get(&name.to_lowercase()).copied().unwrap_or(self.started)
    }
}
