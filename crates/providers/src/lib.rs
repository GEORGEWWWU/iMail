use base64::Engine;
use domain::{AuthKind, ProviderKind, ServerConfig};
use rand::Rng;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy)]
pub struct ProviderActionLink {
    pub label_zh: &'static str,
    pub label_en: &'static str,
    pub url: &'static str,
}

#[derive(Debug, Clone)]
pub struct ProviderTemplate {
    pub kind: ProviderKind,
    pub imap_host: &'static str,
    pub imap_port: u16,
    pub auth_kind: AuthKind,
    pub default_email_suffix: Option<&'static str>,
    pub email_placeholder_zh: &'static str,
    pub email_placeholder_en: &'static str,
    pub help_zh: &'static str,
    pub help_en: &'static str,
    pub action_links: &'static [ProviderActionLink],
}

static QQ_LINKS: &[ProviderActionLink] = &[
    ProviderActionLink {
        label_zh: "打开 QQ 邮箱网页版（设置 → 账户开启 IMAP）",
        label_en: "Open QQ Mail Web (Settings -> Account -> IMAP)",
        url: "https://mail.qq.com/",
    },
    ProviderActionLink {
        label_zh: "官方指引：如何生成 16 位授权码",
        label_en: "Guide: How to generate 16-char auth code",
        url: "https://service.mail.qq.com/detail/0/75",
    },
];

static GMAIL_LINKS: &[ProviderActionLink] = &[
    ProviderActionLink {
        label_zh: "前往 Google 账号生成「应用专用密码」",
        label_en: "Open Google App Passwords",
        url: "https://myaccount.google.com/apppasswords",
    },
    ProviderActionLink {
        label_zh: "打开 Gmail 转发与 POP/IMAP 设置",
        label_en: "Open Gmail POP/IMAP Settings",
        url: "https://mail.google.com/mail/u/0/#settings/fwdandpop",
    },
];

static OUTLOOK_LINKS: &[ProviderActionLink] = &[
    ProviderActionLink {
        label_zh: "前往 Microsoft 账号安全设置（应用密码 / 验证）",
        label_en: "Open Microsoft Account Security",
        url: "https://account.live.com/proofs/manage/additional",
    },
    ProviderActionLink {
        label_zh: "打开 Outlook 网页版 POP 与 IMAP 设置",
        label_en: "Open Outlook Web POP & IMAP Settings",
        url: "https://outlook.live.com/mail/0/options/mail/accounts",
    },
];

static NETEASE_LINKS: &[ProviderActionLink] = &[
    ProviderActionLink {
        label_zh: "打开网易 163 邮箱（设置 → POP3/SMTP/IMAP 获取授权码）",
        label_en: "Open NetEase 163 Mail Settings",
        url: "https://mail.163.com/",
    },
    ProviderActionLink {
        label_zh: "打开网易 126 邮箱网页版",
        label_en: "Open NetEase 126 Mail Web",
        url: "https://mail.126.com/",
    },
];

static ICLOUD_LINKS: &[ProviderActionLink] = &[
    ProviderActionLink {
        label_zh: "前往 Apple 账号生成「App 专用密码」",
        label_en: "Generate Apple App-Specific Password",
        url: "https://account.apple.com/account/manage",
    },
];

static CUSTOM_LINKS: &[ProviderActionLink] = &[
    ProviderActionLink {
        label_zh: "查看标准 IMAPS (RFC 9051) 配置规范",
        label_en: "View Standard IMAPS (RFC 9051) Reference",
        url: "https://www.rfc-editor.org/rfc/rfc9051",
    },
];

pub fn template_for(kind: ProviderKind) -> ProviderTemplate {
    match kind {
        ProviderKind::Gmail => ProviderTemplate {
            kind,
            imap_host: "imap.gmail.com",
            imap_port: 993,
            auth_kind: AuthKind::OAuth2XOAuth2,
            default_email_suffix: Some("@gmail.com"),
            email_placeholder_zh: "输入 Google 账号名（无需填 @gmail.com）",
            email_placeholder_en: "Google username (without @gmail.com)",
            help_zh: "支持 Google OAuth 2.0 浏览器授权，或前往下方入口开启两步验证并生成 16 位应用专用密码。",
            help_en: "Sign in via Google OAuth 2.0 in browser, or generate a 16-char App Password below.",
            action_links: GMAIL_LINKS,
        },
        ProviderKind::Outlook => ProviderTemplate {
            kind,
            imap_host: "outlook.office365.com",
            imap_port: 993,
            auth_kind: AuthKind::OAuth2XOAuth2,
            default_email_suffix: Some("@outlook.com"),
            email_placeholder_zh: "输入用户名（Hotmail 可直接填完整邮箱）",
            email_placeholder_en: "Username (or full @hotmail.com address)",
            help_zh: "支持 Microsoft OAuth 2.0 系统浏览器授权，也可在下方安全设置页确认 IMAP 已开启。",
            help_en: "Sign in via Microsoft OAuth 2.0 in browser or verify IMAP access below.",
            action_links: OUTLOOK_LINKS,
        },
        ProviderKind::QqMail => ProviderTemplate {
            kind,
            imap_host: "imap.qq.com",
            imap_port: 993,
            auth_kind: AuthKind::ImapAuthCode,
            default_email_suffix: Some("@qq.com"),
            email_placeholder_zh: "输入 QQ 号或前缀（Foxmail 可直接填完整地址）",
            email_placeholder_en: "QQ number or prefix (full @foxmail.com also works)",
            help_zh: "请先在 QQ 邮箱网页版开启 IMAP 服务并生成 16 位授权码（非 QQ 登录密码）。",
            help_en: "Enable IMAP in QQ Mail Web Settings and enter your 16-char authorization code.",
            action_links: QQ_LINKS,
        },
        ProviderKind::NetEase163 => ProviderTemplate {
            kind,
            imap_host: "imap.163.com",
            imap_port: 993,
            auth_kind: AuthKind::ImapAuthCode,
            default_email_suffix: Some("@163.com"),
            email_placeholder_zh: "输入 163 前缀（126 邮箱可直接填完整地址）",
            email_placeholder_en: "163 prefix (or full @126.com address)",
            help_zh: "点击下方入口登录网易邮箱，在「设置 → POP3/SMTP/IMAP」开启 IMAP 并生成客户端授权密码。",
            help_en: "Open NetEase Mail settings below to enable IMAP and create an authorization password.",
            action_links: NETEASE_LINKS,
        },
        ProviderKind::ICloud => ProviderTemplate {
            kind,
            imap_host: "imap.mail.me.com",
            imap_port: 993,
            auth_kind: AuthKind::AppPassword,
            default_email_suffix: Some("@icloud.com"),
            email_placeholder_zh: "输入 iCloud 邮箱前缀",
            email_placeholder_en: "iCloud username (without @icloud.com)",
            help_zh: "点击下方入口登录 Apple 账号，在「登录与安全性 → App 专用密码」中生成密码。",
            help_en: "Sign in to Apple Account below and generate an App-Specific Password.",
            action_links: ICLOUD_LINKS,
        },
        ProviderKind::CustomImap => ProviderTemplate {
            kind,
            imap_host: "",
            imap_port: 993,
            auth_kind: AuthKind::AppPassword,
            default_email_suffix: None,
            email_placeholder_zh: "输入完整企业邮箱地址，例如 name@company.com",
            email_placeholder_en: "Full email address, e.g. name@company.com",
            help_zh: "适用于企业邮箱与自建邮箱，填写完整邮箱地址、IMAPS 服务器地址与密码/授权码。",
            help_en: "For enterprise or self-hosted servers. Enter full address, IMAPS host, and password.",
            action_links: CUSTOM_LINKS,
        },
    }
}

/// Resolves the final email address from user input and optional provider suffix.
/// If the user already typed `@` (e.g. `dev@foxmail.com` or `me@126.com`), preserves it as-is.
pub fn resolve_full_email(raw_input: &str, default_suffix: Option<&str>) -> String {
    let trimmed = raw_input.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.contains('@') {
        trimmed.to_string()
    } else if let Some(suffix) = default_suffix {
        format!("{trimmed}{suffix}")
    } else {
        trimmed.to_string()
    }
}

/// Automatically detects the underlying email provider from an email address.
/// Note: Foxmail is a client brand; `@foxmail.com` addresses route to QQ Mail IMAP.
pub fn detect_provider_from_email(email: &str) -> ProviderKind {
    let domain = email
        .split('@')
        .nth(1)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match domain.as_str() {
        "gmail.com" | "googlemail.com" => ProviderKind::Gmail,
        "outlook.com" | "hotmail.com" | "live.com" | "msn.com" => ProviderKind::Outlook,
        "qq.com" | "foxmail.com" | "vip.qq.com" => ProviderKind::QqMail,
        "163.com" | "126.com" | "yeah.net" => ProviderKind::NetEase163,
        "icloud.com" | "me.com" | "mac.com" => ProviderKind::ICloud,
        _ => ProviderKind::CustomImap,
    }
}

pub fn default_server_config(kind: ProviderKind) -> ServerConfig {
    let t = template_for(kind);
    ServerConfig {
        imap_host: t.imap_host.to_string(),
        imap_port: t.imap_port,
        use_tls: true,
        idle_enabled: true,
        poll_interval_secs: 300,
        initial_sync_days: 30,
    }
}

#[derive(Debug, Clone)]
pub struct PkceChallenge {
    pub verifier: String,
    pub challenge: String,
    pub state: String,
}

/// Generates a RFC 7636 PKCE verifier/S256 challenge pair for native desktop OAuth 2.0.
pub fn generate_pkce() -> PkceChallenge {
    let mut rng = rand::rng();
    let verifier_bytes: [u8; 32] = rng.random();
    let state_bytes: [u8; 16] = rng.random();
    let verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(verifier_bytes);
    let state = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(state_bytes);
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
    PkceChallenge {
        verifier,
        challenge,
        state,
    }
}

/// Builds the OAuth 2.0 authorization URL for Gmail or Outlook using loopback redirect + PKCE.
pub fn build_oauth_authorize_url(
    kind: ProviderKind,
    client_id: &str,
    redirect_port: u16,
    pkce: &PkceChallenge,
) -> Option<String> {
    let redirect_uri = format!("http://127.0.0.1:{redirect_port}/oauth/callback");
    let (auth_endpoint, scope) = match kind {
        ProviderKind::Gmail => (
            "https://accounts.google.com/o/oauth2/v2/auth",
            "https://mail.google.com/ email",
        ),
        ProviderKind::Outlook => (
            "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
            "https://outlook.office.com/IMAP.AccessAsUser.All offline_access email",
        ),
        _ => return None,
    };

    let mut url = url::Url::parse(auth_endpoint).ok()?;
    url.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("scope", scope)
        .append_pair("code_challenge", &pkce.challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", &pkce.state)
        .append_pair("access_type", "offline")
        .append_pair("prompt", "consent");
    Some(url.to_string())
}

/// Builds the RFC-compliant SASL XOAUTH2 initial client response string.
pub fn build_xoauth2_string(email: &str, access_token: &str) -> String {
    format!("user={email}\x01auth=Bearer {access_token}\x01\x01")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_foxmail_as_qq_imap() {
        assert_eq!(detect_provider_from_email("dev@foxmail.com"), ProviderKind::QqMail);
        assert_eq!(detect_provider_from_email("a@gmail.com"), ProviderKind::Gmail);
        assert_eq!(detect_provider_from_email("b@outlook.com"), ProviderKind::Outlook);
        assert_eq!(detect_provider_from_email("c@corp.io"), ProviderKind::CustomImap);
    }

    #[test]
    fn resolves_preset_email_suffix_cleanly() {
        assert_eq!(resolve_full_email("123456", Some("@qq.com")), "123456@qq.com");
        assert_eq!(resolve_full_email("me@foxmail.com", Some("@qq.com")), "me@foxmail.com");
        assert_eq!(resolve_full_email("admin@corp.io", None), "admin@corp.io");
    }

    #[test]
    fn builds_pkce_and_oauth_url() {
        let pkce = generate_pkce();
        let url = build_oauth_authorize_url(ProviderKind::Gmail, "test-client", 43123, &pkce).unwrap();
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("127.0.0.1%3A43123"));
    }
}
