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
    pub supported_auth_kinds: &'static [AuthKind],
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
        label_zh: "前往 Google 账号生成 16 位「应用专用密码」",
        label_en: "Open Google App Passwords",
        url: "https://myaccount.google.com/apppasswords",
    },
    ProviderActionLink {
        label_zh: "打开 Gmail 转发与 POP/IMAP 设置",
        label_en: "Open Gmail POP/IMAP Settings",
        url: "https://mail.google.com/mail/u/0/#settings/fwdandpop",
    },
];

static OUTLOOK_LINKS: &[ProviderActionLink] = &[];

static NETEASE_LINKS: &[ProviderActionLink] = &[
    ProviderActionLink {
        label_zh: "打开 163 邮箱",
        label_en: "Open 163 Mail",
        url: "https://mail.163.com/",
    },
    ProviderActionLink {
        label_zh: "打开 126 邮箱",
        label_en: "Open 126 Mail",
        url: "https://mail.126.com/",
    },
    ProviderActionLink {
        label_zh: "网易授权码指引",
        label_en: "NetEase authorization code guide",
        url: "https://help.mail.126.com/faqDetail.do?code=d7a5dc8471cd0c0e8b4b8f4f8e49998b374173cfe9171305fa1ce630d7f67ac286624f309a1a7089",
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

static AUTH_APP_AND_OAUTH: &[AuthKind] = &[AuthKind::AppPassword, AuthKind::OAuth2XOAuth2];
static AUTH_OAUTH_ONLY: &[AuthKind] = &[AuthKind::OAuth2XOAuth2];
static AUTH_CODE_ONLY: &[AuthKind] = &[AuthKind::ImapAuthCode];
static AUTH_APP_ONLY: &[AuthKind] = &[AuthKind::AppPassword];

pub fn template_for(kind: ProviderKind) -> ProviderTemplate {
    match kind {
        ProviderKind::Gmail => ProviderTemplate {
            kind,
            imap_host: "imap.gmail.com",
            imap_port: 993,
            // Default to Google's official 16-char App Password (IMAP LOGIN) so users can connect
            // without registering their own Google Cloud OAuth app; OAuth 2.0 remains selectable.
            auth_kind: AuthKind::AppPassword,
            supported_auth_kinds: AUTH_APP_AND_OAUTH,
            default_email_suffix: Some("@gmail.com"),
            email_placeholder_zh: "输入 Google 账号名（无需填 @gmail.com）",
            email_placeholder_en: "Google username (without @gmail.com)",
            help_zh: "推荐：开启 Google 两步验证后在下方生成 16 位「应用专用密码」（粘贴时自动去除空格）。也可切换 OAuth 2.0 并使用自建 Google Cloud 桌面端凭证授权。",
            help_en: "Recommended: Enable 2-Step Verification and generate a 16-char Google App Password below (spaces are stripped automatically), or switch to OAuth 2.0 with your own Google Cloud Desktop client.",
            action_links: GMAIL_LINKS,
        },
        ProviderKind::Outlook => ProviderTemplate {
            kind,
            imap_host: "graph.microsoft.com",
            imap_port: 443,
            // Personal Outlook.com and M365 accounts sync natively over Microsoft Graph API + OAuth 2.0 PKCE.
            auth_kind: AuthKind::OAuth2XOAuth2,
            supported_auth_kinds: AUTH_OAUTH_ONLY,
            default_email_suffix: Some("@outlook.com"),
            email_placeholder_zh: "通过 Microsoft 账户登录自动获取",
            email_placeholder_en: "Detected automatically via Microsoft sign-in",
            help_zh: "直接跳转微软官方登录页，通过 Microsoft Graph 官方加密接口收信，支持 @outlook.com、@hotmail.com、@live.com、@msn.com 及 Microsoft 365。无需在网页端开启 IMAP，也无需手动填写任何服务器或令牌。",
            help_en: "Sign in directly with your Microsoft account via official Microsoft Graph API (@outlook.com, @hotmail.com, @live.com, @msn.com, or Microsoft 365). No web IMAP toggle or manual setup needed.",
            action_links: OUTLOOK_LINKS,
        },
        ProviderKind::QqMail => ProviderTemplate {
            kind,
            imap_host: "imap.qq.com",
            imap_port: 993,
            auth_kind: AuthKind::ImapAuthCode,
            supported_auth_kinds: AUTH_CODE_ONLY,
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
            supported_auth_kinds: AUTH_CODE_ONLY,
            default_email_suffix: Some("@163.com"),
            email_placeholder_zh: "163 前缀，或完整的 126 / yeah.net 地址",
            email_placeholder_en: "163 username or full 126 / yeah.net address",
            help_zh: "在网易邮箱「设置 → POP3/SMTP/IMAP」开启 IMAP 服务并新增授权密码。",
            help_en: "In NetEase Mail Settings → POP3/SMTP/IMAP, enable IMAP and create an authorization code.",
            action_links: NETEASE_LINKS,
        },
        ProviderKind::ICloud => ProviderTemplate {
            kind,
            imap_host: "imap.mail.me.com",
            imap_port: 993,
            auth_kind: AuthKind::AppPassword,
            supported_auth_kinds: AUTH_APP_ONLY,
            default_email_suffix: Some("@icloud.com"),
            email_placeholder_zh: "输入 iCloud 邮箱前缀（@me.com / @mac.com 填完整地址）",
            email_placeholder_en: "iCloud username (or full @me.com / @mac.com address)",
            help_zh: "需开启 Apple 双重认证，并在「登录与安全性 → App 专用密码」生成 xxxx-xxxx-xxxx-xxxx 格式密码。",
            help_en: "Requires Apple 2FA. Generate an xxxx-xxxx-xxxx-xxxx App-Specific Password in Apple Account settings.",
            action_links: ICLOUD_LINKS,
        },
        ProviderKind::CustomImap | ProviderKind::ChinaMobile139 => ProviderTemplate {
            kind,
            imap_host: "",
            imap_port: 993,
            auth_kind: AuthKind::AppPassword,
            supported_auth_kinds: AUTH_APP_ONLY,
            default_email_suffix: None,
            email_placeholder_zh: "输入完整企业邮箱地址，例如 name@company.com",
            email_placeholder_en: "Full email address, e.g. name@company.com",
            help_zh: "适用于企业邮箱与自建邮箱，填写完整邮箱地址、IMAPS 服务器地址（端口通常为 993）与密码/授权码。",
            help_en: "For enterprise or self-hosted servers. Enter full address, IMAPS host (usually port 993), and password.",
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

/// Routes a complete NetEase personal mailbox address to its official IMAP server.
pub fn netease_imap_server(email: &str) -> Option<ServerConfig> {
    let (username, domain) = email.split_once('@')?;
    if username.is_empty() || username.contains(char::is_whitespace) {
        return None;
    }
    let host = match domain.to_ascii_lowercase().as_str() {
        "163.com" => "imap.163.com",
        "126.com" => "imap.126.com",
        "yeah.net" => "imap.yeah.net",
        _ => return None,
    };
    Some(ServerConfig {
        imap_host: host.to_string(),
        ..default_server_config(ProviderKind::NetEase163)
    })
}

/// Normalizes a user-pasted IMAP credential according to provider format rules:
/// - Google App Passwords and QQ auth codes have internal whitespace stripped.
/// - NetEase auth codes, iCloud App-Specific Passwords, custom passwords, and OAuth
///   tokens only trim outer whitespace.
pub fn normalize_imap_secret(kind: ProviderKind, auth_kind: AuthKind, raw: &str) -> String {
    match (kind, auth_kind) {
        (ProviderKind::NetEase163, AuthKind::ImapAuthCode) => raw.trim().to_string(),
        (ProviderKind::Gmail, AuthKind::AppPassword)
        | (_, AuthKind::ImapAuthCode) => raw.chars().filter(|c| !c.is_whitespace()).collect(),
        _ => raw.trim().to_string(),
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
        poll_interval_secs: 30,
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

/// Built-in Microsoft Entra ID Public Client ID for iMail (RFC 8252 PKCE native desktop app, no client secret).
/// Can be overridden at compile time via `IMAIL_OUTLOOK_CLIENT_ID`.
pub const DEFAULT_OUTLOOK_CLIENT_ID: &str = match option_env!("IMAIL_OUTLOOK_CLIENT_ID") {
    Some(id) => id,
    None => "1ede46cc-ea47-48c8-8b24-0f258ba887b1",
};

/// Returns the built-in public OAuth 2.0 Client ID for providers that support one-click sign-in.
pub fn default_oauth_client_id(kind: ProviderKind) -> Option<&'static str> {
    match kind {
        ProviderKind::Outlook => Some(DEFAULT_OUTLOOK_CLIENT_ID),
        _ => None,
    }
}

/// Official OAuth 2.0 token endpoint for providers supporting XOAUTH2.
pub fn oauth_token_endpoint(kind: ProviderKind) -> Option<&'static str> {
    match kind {
        ProviderKind::Gmail => Some("https://oauth2.googleapis.com/token"),
        ProviderKind::Outlook => Some("https://login.microsoftonline.com/common/oauth2/v2.0/token"),
        _ => None,
    }
}

/// Official OAuth 2.0 scope string requested during interactive authorization.
pub fn oauth_scopes(kind: ProviderKind) -> Option<&'static str> {
    match kind {
        ProviderKind::Gmail => Some("https://mail.google.com/ email"),
        ProviderKind::Outlook => Some(
            "https://graph.microsoft.com/Mail.Read https://graph.microsoft.com/User.Read offline_access openid profile email",
        ),
        _ => None,
    }
}

/// Scope string sent when refreshing an access token (required/recommended by Microsoft v2.0).
pub fn oauth_refresh_scopes(kind: ProviderKind) -> Option<&'static str> {
    match kind {
        ProviderKind::Outlook => {
            Some("https://graph.microsoft.com/Mail.Read https://graph.microsoft.com/User.Read offline_access")
        }
        _ => None,
    }
}

/// RFC 8252 loopback redirect URI matching each provider's registered desktop platform format:
/// - Microsoft Entra ID Mobile & Desktop platform registers `http://localhost` (port ignored dynamically).
/// - Google Desktop OAuth accepts `http://127.0.0.1:<port>/oauth/callback`.
pub fn oauth_redirect_uri(kind: ProviderKind, redirect_port: u16) -> String {
    match kind {
        ProviderKind::Outlook => format!("http://localhost:{redirect_port}"),
        _ => format!("http://127.0.0.1:{redirect_port}/oauth/callback"),
    }
}

/// Google's OAuth 2.0 Desktop App client still requires `client_secret` at `/token`,
/// whereas Microsoft Entra ID Public Client PKCE does not.
pub fn oauth_requires_client_secret(kind: ProviderKind) -> bool {
    matches!(kind, ProviderKind::Gmail)
}

/// Builds the OAuth 2.0 authorization URL for Gmail or Outlook using RFC 8252 loopback redirect + PKCE.
/// Returns `None` if `client_id` is empty or the provider does not support OAuth 2.0.
pub fn build_oauth_authorize_url(
    kind: ProviderKind,
    client_id: &str,
    redirect_port: u16,
    pkce: &PkceChallenge,
) -> Option<String> {
    let client_id = client_id.trim();
    if client_id.is_empty() {
        return None;
    }
    let redirect_uri = oauth_redirect_uri(kind, redirect_port);
    let auth_endpoint = match kind {
        ProviderKind::Gmail => "https://accounts.google.com/o/oauth2/v2/auth",
        ProviderKind::Outlook => "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
        _ => return None,
    };
    let scope = oauth_scopes(kind)?;

    let mut url = url::Url::parse(auth_endpoint).ok()?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("client_id", client_id)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("scope", scope)
            .append_pair("code_challenge", &pkce.challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &pkce.state);
        match kind {
            ProviderKind::Gmail => {
                q.append_pair("access_type", "offline")
                    .append_pair("prompt", "consent");
            }
            ProviderKind::Outlook => {
                q.append_pair("response_mode", "query")
                    .append_pair("prompt", "select_account");
            }
            _ => {}
        }
    }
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
    fn resolves_netease_domain_hosts() {
        for (email, host) in [
            ("a@163.com", "imap.163.com"),
            ("a@126.com", "imap.126.com"),
            ("a@126.COM", "imap.126.com"),
            ("a@yeah.net", "imap.yeah.net"),
        ] {
            let server = netease_imap_server(email).unwrap();
            assert_eq!(server.imap_host, host);
            assert_eq!(server.imap_port, 993);
            assert!(server.use_tls);
        }
        for email in ["a@", "@126.com", "a b@126.com", "a@126.com@example.com", "a@example.com"] {
            assert!(netease_imap_server(email).is_none());
        }
    }

    #[test]
    fn normalizes_provider_secrets() {
        assert_eq!(
            normalize_imap_secret(ProviderKind::Gmail, AuthKind::AppPassword, "abcd efgh ijkl mnop"),
            "abcdefghijklmnop"
        );
        assert_eq!(
            normalize_imap_secret(ProviderKind::QqMail, AuthKind::ImapAuthCode, " abcd efgh "),
            "abcdefgh"
        );
        assert_eq!(
            normalize_imap_secret(ProviderKind::NetEase163, AuthKind::ImapAuthCode, " \r\nAa7xK2mQp3bRw9Zn\t"),
            "Aa7xK2mQp3bRw9Zn"
        );
        assert_eq!(
            normalize_imap_secret(ProviderKind::NetEase163, AuthKind::ImapAuthCode, " Aa7x K2mQ "),
            "Aa7x K2mQ"
        );
        assert_eq!(
            normalize_imap_secret(ProviderKind::ICloud, AuthKind::AppPassword, " abcd-efgh-ijkl-mnop "),
            "abcd-efgh-ijkl-mnop"
        );
    }

    #[test]
    fn builds_pkce_and_oauth_url() {
        let pkce = generate_pkce();
        assert!(build_oauth_authorize_url(ProviderKind::Gmail, "   ", 43123, &pkce).is_none());
        let gmail_url = build_oauth_authorize_url(ProviderKind::Gmail, "test-client", 43123, &pkce).unwrap();
        assert!(gmail_url.contains("code_challenge_method=S256"));
        assert!(gmail_url.contains("127.0.0.1%3A43123"));
        assert!(gmail_url.contains("access_type=offline"));

        let outlook_cid = default_oauth_client_id(ProviderKind::Outlook).unwrap();
        assert!(!outlook_cid.is_empty());
        assert_eq!(oauth_redirect_uri(ProviderKind::Outlook, 43123), "http://localhost:43123");
        let outlook_url = build_oauth_authorize_url(ProviderKind::Outlook, outlook_cid, 43123, &pkce).unwrap();
        assert!(outlook_url.contains("Mail.Read"));
        assert!(outlook_url.contains("openid"));
        assert!(outlook_url.contains("offline_access"));
        assert!(outlook_url.contains("http%3A%2F%2Flocalhost%3A43123"));
        assert!(!outlook_url.contains("access_type=offline"));
    }
}
