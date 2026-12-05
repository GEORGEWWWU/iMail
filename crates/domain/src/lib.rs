use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProviderKind {
    Gmail,
    Outlook,
    QqMail,
    NetEase163,
    ICloud,
    ChinaMobile139,
    CustomImap,
}

impl ProviderKind {
    pub fn display_name(&self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::Gmail, _) => "Gmail",
            (Self::Outlook, _) => "Outlook",
            (Self::QqMail, true) => "QQ 邮箱",
            (Self::QqMail, false) => "QQ Mail",
            (Self::NetEase163, true) => "网易 163 / 126",
            (Self::NetEase163, false) => "163 / 126 Mail",
            (Self::ICloud, _) => "iCloud Mail",
            (Self::ChinaMobile139, true) => "中国移动 139 邮箱",
            (Self::ChinaMobile139, false) => "China Mobile 139 Mail",
            (Self::CustomImap, true) => "通用 IMAP / 企业邮箱",
            (Self::CustomImap, false) => "Custom IMAP / Enterprise",
        }
    }

    pub fn badge_color_hex(&self) -> u32 {
        match self {
            Self::Gmail => 0x2878D0,
            Self::Outlook => 0x0F6CBD,
            Self::QqMail => 0x159B78,
            Self::NetEase163 => 0xD9534F,
            Self::ICloud => 0x000000,
            Self::ChinaMobile139 => 0x0085D0,
            Self::CustomImap => 0x5A7184,
        }
    }

    pub fn short_label(&self) -> &'static str {
        match self {
            Self::Gmail => "GM",
            Self::Outlook => "OL",
            Self::QqMail => "QQ",
            Self::NetEase163 => "163",
            Self::ICloud => "iC",
            Self::ChinaMobile139 => "139",
            Self::CustomImap => "IM",
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Gmail => "gmail",
            Self::Outlook => "outlook",
            Self::QqMail => "qq",
            Self::NetEase163 => "163",
            Self::ICloud => "icloud",
            Self::ChinaMobile139 => "139",
            Self::CustomImap => "custom_imap",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "gmail" => Self::Gmail,
            "outlook" => Self::Outlook,
            "qq" => Self::QqMail,
            "163" => Self::NetEase163,
            "icloud" => Self::ICloud,
            "139" => Self::ChinaMobile139,
            _ => Self::CustomImap,
        }
    }

    pub fn for_imap_account(self, email: &str, host: &str) -> Self {
        if self == Self::CustomImap
            && (is_china_mobile_imap_host(host)
                || email.split_once('@').is_some_and(|(name, domain)| {
                    !name.is_empty() && domain.eq_ignore_ascii_case("139.com")
                }))
        {
            Self::ChinaMobile139
        } else {
            self
        }
    }
}

pub fn is_china_mobile_imap_host(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    ["imap.139.com", "imap.10086.cn"]
        .iter()
        .any(|official| host.eq_ignore_ascii_case(official))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthKind {
    OAuth2XOAuth2,
    AppPassword,
    ImapAuthCode,
}

impl AuthKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::OAuth2XOAuth2 => "oauth2_xoauth2",
            Self::AppPassword => "app_password",
            Self::ImapAuthCode => "imap_auth_code",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "oauth2_xoauth2" => Self::OAuth2XOAuth2,
            "imap_auth_code" => Self::ImapAuthCode,
            _ => Self::AppPassword,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    pub imap_host: String,
    pub imap_port: u16,
    pub use_tls: bool,
    pub idle_enabled: bool,
    pub poll_interval_secs: u64,
    pub initial_sync_days: u32,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            imap_host: String::new(),
            imap_port: 993,
            use_tls: true,
            idle_enabled: true,
            poll_interval_secs: 30,
            initial_sync_days: 30,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncState {
    Idle,
    Syncing,
    ConnectedIdle,
    AuthExpired,
    Error(String),
    Disabled,
}

impl SyncState {
    pub fn as_str(&self) -> String {
        match self {
            Self::Idle => "idle".to_string(),
            Self::Syncing => "syncing".to_string(),
            Self::ConnectedIdle => "connected_idle".to_string(),
            Self::AuthExpired => "auth_expired".to_string(),
            Self::Error(e) => format!("error:{e}"),
            Self::Disabled => "disabled".to_string(),
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        if let Some(rest) = s.strip_prefix("error:") {
            Self::Error(rest.to_string())
        } else {
            match s {
                "syncing" => Self::Syncing,
                "connected_idle" => Self::ConnectedIdle,
                "auth_expired" => Self::AuthExpired,
                "disabled" => Self::Disabled,
                _ => Self::Idle,
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub provider: ProviderKind,
    pub email: String,
    pub display_name: String,
    pub auth_kind: AuthKind,
    pub server: ServerConfig,
    pub sync_state: SyncState,
    pub enabled: bool,
    pub notifications_enabled: bool,
    pub credential_ref: String,
    pub unread_count: u64,
    pub last_sync_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpecialUse {
    Inbox,
    Archive,
    Starred,
    All,
    Trash,
    Other,
}

impl SpecialUse {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::Archive => "archive",
            Self::Starred => "starred",
            Self::All => "all",
            Self::Trash => "trash",
            Self::Other => "other",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "inbox" => Self::Inbox,
            "archive" => Self::Archive,
            "starred" => Self::Starred,
            "all" => Self::All,
            "trash" => Self::Trash,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Mailbox {
    pub id: String,
    pub account_id: String,
    pub remote_name: String,
    pub display_name: String,
    pub special_use: SpecialUse,
    pub uid_validity: u32,
    pub last_uid: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BodyCacheState {
    HeaderOnly,
    Cached,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageSummary {
    pub id: String,
    pub account_id: String,
    pub account_provider: ProviderKind,
    pub account_email: String,
    pub mailbox_id: String,
    pub uid_validity: u32,
    pub uid: u32,
    pub message_id_header: String,
    pub from_name: String,
    pub from_addr: String,
    pub to_addr: String,
    pub subject: String,
    pub snippet: String,
    pub date_ts: i64,
    pub is_read: bool,
    pub is_starred: bool,
    pub is_archived: bool,
    pub has_attachments: bool,
    pub body_cached: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attachment {
    pub id: String,
    pub message_id: String,
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub downloaded_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageDetail {
    pub summary: MessageSummary,
    pub body_text: String,
    pub body_html: Option<String>,
    pub attachments: Vec<Attachment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavSection {
    Inbox,
    Unread,
    Starred,
    Archive,
    AllMail,
    Account(usize),
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickFilter {
    All,
    Unread,
    Starred,
    HasAttachments,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Locale {
    ZhCn,
    EnUs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    Auto,
    Light,
    Dark,
}

fn default_true() -> bool {
    true
}

fn default_sound_volume() -> u8 {
    50
}

fn default_sound_id() -> String {
    "outlook".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub theme: ThemeMode,
    pub locale: Locale,
    pub notifications_enabled: bool,
    pub minimize_to_tray_on_close: bool,
    pub block_remote_images_by_default: bool,
    pub default_poll_interval_secs: u64,
    pub max_body_cache_mb: u32,
    pub auto_start_enabled: bool,
    #[serde(default)]
    pub auto_start_silent: bool,
    #[serde(default)]
    pub sidebar_collapsed: bool,
    #[serde(default)]
    pub pinned_sidebar_accounts: Vec<String>,
    #[serde(default = "default_true")]
    pub notification_sound_enabled: bool,
    #[serde(default = "default_sound_volume")]
    pub notification_sound_volume: u8,
    #[serde(default = "default_sound_id")]
    pub notification_sound_id: String,
    #[serde(default = "default_true")]
    pub desktop_notification_enabled: bool,
    #[serde(default = "default_true")]
    pub desktop_notification_sound_enabled: bool,
    #[serde(default)]
    pub auto_check_updates: bool,
    #[serde(default)]
    pub ignored_update_version: Option<String>,
    #[serde(default)]
    pub low_performance_mode: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Auto,
            locale: Locale::ZhCn,
            notifications_enabled: true,
            minimize_to_tray_on_close: true,
            block_remote_images_by_default: true,
            default_poll_interval_secs: 30,
            max_body_cache_mb: 128,
            auto_start_enabled: false,
            auto_start_silent: false,
            sidebar_collapsed: false,
            pinned_sidebar_accounts: Vec::new(),
            notification_sound_enabled: true,
            notification_sound_volume: 50,
            notification_sound_id: default_sound_id(),
            desktop_notification_enabled: true,
            desktop_notification_sound_enabled: true,
            auto_check_updates: false,
            ignored_update_version: None,
            low_performance_mode: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct MailQuery {
    pub account_id: Option<String>,
    pub unread_only: bool,
    pub starred_only: bool,
    pub archived_only: bool,
    pub include_archived: bool,
    pub has_attachments_only: bool,
    pub search_text: Option<String>,
    pub limit: usize,
    pub offset: usize,
}
