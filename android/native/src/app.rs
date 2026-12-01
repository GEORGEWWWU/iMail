use super::{link_safety, platform};
use anyhow::{Context, Result, bail, ensure};
use chrono::{Days, Local, Utc};
use domain::{Account, AppSettings, MailQuery, ProviderKind, SyncState};
use mime_reader::{EmailLayout, EmailLength, InlineSpan, SafeBlock, TextAlign};
use security::{CredentialStore, StoredSecret};
use serde_json::{Value, json};

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use storage::MailDatabase;
use sync_engine::{SyncEvent, SyncManager};
use tokio::runtime::Runtime;
use uuid::Uuid;

static APP: OnceLock<App> = OnceLock::new();
static INIT: Mutex<()> = Mutex::new(());
const PROVIDERS: [ProviderKind; 6] = [
    ProviderKind::QqMail,
    ProviderKind::Gmail,
    ProviderKind::Outlook,
    ProviderKind::NetEase163,
    ProviderKind::ICloud,
    ProviderKind::CustomImap,
];

struct App {
    db: MailDatabase,
    data: PathBuf,
    vault: Arc<CredentialStore>,
    sync: SyncManager,
    runtime: Runtime,
    changes: Mutex<()>,
}

pub fn request(input: Value) -> Result<Value> {
    let op = input["op"].as_str().context("Missing request operation")?;
    if op == "init" {
        let _guard = INIT.lock().unwrap();
        if APP.get().is_none() {
            let data = PathBuf::from(input["path"].as_str().context("Missing data directory")?);
            let app = App::new(data)?;
            let _ = APP.set(app);
            APP.get().unwrap().resume()?;
        }
        return Ok(json!({"version": env!("CARGO_PKG_VERSION")}));
    }
    let app = APP.get().context("iMail has not started")?;
    app.request(op, &input)
}

impl App {
    fn new(data: PathBuf) -> Result<Self> {
        let db = MailDatabase::open(data.join("imail.sqlite"))?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let sync = SyncManager::with_poll_interval(db.load_settings()?.default_poll_interval_secs);
        let mut events = sync.subscribe();
        runtime.spawn(async move {
            loop {
                let data = match events.recv().await {
                    Ok(SyncEvent::AccountUpdated(_)) => json!({"event": "changed"}),
                    Ok(SyncEvent::ManualSyncCompleted {account_id, request_id, success}) =>
                        json!({"event":"sync", "id":account_id, "request":request_id, "success":success}),
                    Ok(SyncEvent::NewMessages(messages)) => json!({"event":"mail","notices":
                        messages.into_iter().map(|n| json!({"id":n.msg_id, "from":n.from_name,
                            "address":n.from_addr, "subject":n.subject, "snippet":n.snippet,
                            "avatar":n.avatar_path, "account":n.account_email})).collect::<Vec<_>>()}),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) =>
                        json!({"event":"changed"}),
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                let _ = platform::dispatch(data);
            }
        });
        let vault = Arc::new(CredentialStore::with_android_keystore(
            &data,
            platform::vault,
        ));
        Ok(Self {
            db,
            data,
            vault,
            sync,
            runtime,
            changes: Mutex::new(()),
        })
    }

    fn resume(&self) -> Result<()> {
        for account in self.db.list_accounts()? {
            self.sync.ensure_account_actor(
                self.runtime.handle(),
                account,
                self.db.clone(),
                self.vault.clone(),
            );
        }
        Ok(())
    }

    fn request(&self, op: &str, value: &Value) -> Result<Value> {
        let id = value["id"].as_str().unwrap_or_default();
        match op {
            "state" => Ok(json!({
                "settings": self.db.load_settings()?, "accounts": self.db.list_accounts()?,
                "counts": self.db.counts_overview()?, "db_bytes": self.db.db_size_bytes(),
            })),
            "list" => {
                let folder = value["folder"].as_str().unwrap_or_default();
                let filter = value["filter"].as_str().unwrap_or_default();
                let query = MailQuery {
                    account_id: value["account"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                    unread_only: folder == "unread" || filter == "unread",
                    starred_only: folder == "star" || filter == "star",
                    archived_only: folder == "archive",
                    include_archived: matches!(folder, "all" | "archive" | "star"),
                    has_attachments_only: filter == "attachment",
                    search_text: value["search"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_owned),
                    limit: 60,
                    offset: value["offset"].as_u64().unwrap_or(0).min(1_000_000) as usize,
                };
                let (messages, total) = self.db.query_messages(&query)?;
                Ok(json!({"messages":messages, "total":total}))
            }
            "detail" => {
                let message = self
                    .db
                    .get_message_detail(id)?
                    .context("Message is unavailable")?;
                let html = message
                    .body_html
                    .as_deref()
                    .map(mime_reader::html_to_safe_document);
                let plain = if message.body_text.trim().is_empty() {
                    html.as_ref()
                        .map(mime_reader::safe_document_to_plain)
                        .unwrap_or_default()
                } else {
                    message.body_text
                };
                Ok(
                    json!({"summary":message.summary,"attachments":message.attachments,"plain":plain,
                    "blocks":html.as_ref().map(|doc| blocks(&doc.blocks)),
                    "remote":html.as_ref().map_or(0, |doc| doc.remote_image_count),
                    "stripped":html.as_ref().map_or(0, |doc| doc.stripped_unsafe_elements),
                    "truncated":html.is_some_and(|doc| doc.truncated)}),
                )
            }
            "read" => {
                self.db
                    .set_read(id, value["enabled"].as_bool().unwrap_or(true))?;
                Ok(Value::Null)
            }
            "star" => {
                self.db
                    .set_starred(id, value["enabled"].as_bool().unwrap_or(false))?;
                Ok(Value::Null)
            }
            "archive" => {
                self.db
                    .set_archived(id, value["enabled"].as_bool().unwrap_or(false))?;
                Ok(Value::Null)
            }
            "read_all" => Ok(json!(
                self.db
                    .mark_all_read(value["account"].as_str().filter(|s| !s.is_empty()))?
            )),
            "sync" => {
                self.resume()?;
                let accounts: Vec<_> = self
                    .db
                    .list_accounts()?
                    .into_iter()
                    .filter(|a| a.enabled)
                    .map(|a| a.id)
                    .collect();
                if !accounts.is_empty() {
                    self.sync
                        .request_manual_sync(value["request"].as_u64().unwrap_or(0) as usize);
                }
                Ok(json!(accounts))
            }
            "resume" => {
                self.resume()?;
                Ok(Value::Null)
            }
            "pause" => {
                self.sync.stop_all_actors();
                Ok(Value::Null)
            }
            "templates" => {
                let zh = value["zh"].as_bool().unwrap_or(true);
                Ok(json!(PROVIDERS.map(|kind| {
                    let t = providers::template_for(kind);
                    json!({"id":kind, "name":kind.display_name(zh), "color":kind.badge_color_hex(),
                        "label":kind.short_label(), "host":t.imap_host, "port":t.imap_port,
                        "suffix":t.default_email_suffix,"hint":if zh { t.email_placeholder_zh } else { t.email_placeholder_en },
                        "help":if zh {t.help_zh} else {t.help_en}, "links":t.action_links.iter()
                            .map(|l| json!({"title":if zh {l.label_zh} else {l.label_en},"url":l.url}))
                            .collect::<Vec<_>>()})
                })))
            }
            "test_account" | "connect" => self.connect(value, op == "connect"),
            "account_enabled" | "account_notices" | "delete_account" => {
                let _guard = self.changes.lock().unwrap();
                let account = self
                    .db
                    .list_accounts()?
                    .into_iter()
                    .find(|a| a.id == id)
                    .context("Account is unavailable")?;
                let enabled = value["enabled"].as_bool().unwrap_or(false);
                match op {
                    "account_enabled" => {
                        self.db.set_account_enabled(id, enabled)?;
                        self.db.update_account_sync_state(
                            id,
                            &if enabled {
                                SyncState::Idle
                            } else {
                                SyncState::Disabled
                            },
                        )?;
                        if enabled {
                            self.resume()?;
                        } else {
                            self.sync.stop_account_actor(id);
                        }
                    }
                    "account_notices" => {
                        self.db.set_account_notifications(id, enabled)?;
                        self.sync.stop_account_actor(id);
                        self.resume()?;
                    }
                    _ => {
                        self.sync.stop_account_actor(id);
                        self.db.delete_account(id)?;
                        self.vault.delete(&account.credential_ref)?;
                        let mut settings = self.db.load_settings()?;
                        settings.pinned_sidebar_accounts.retain(|item| item != id);
                        self.db.save_settings(&settings)?;
                    }
                }
                Ok(Value::Null)
            }
            "settings" => {
                let _guard = self.changes.lock().unwrap();
                let mut settings = serde_json::to_value(self.db.load_settings()?)?;
                for (key, value) in value["patch"].as_object().context("Missing settings")? {
                    ensure!(settings.get(key).is_some(), "Unknown setting");
                    settings[key] = value.clone();
                }
                let settings: AppSettings = serde_json::from_value(settings)?;
                self.db.save_settings(&settings)?;
                self.sync
                    .set_poll_interval_secs(settings.default_poll_interval_secs);
                Ok(Value::Null)
            }
            "stats" => {
                let today = Local::now().date_naive();
                let counts = self.db.daily_mail_counts(34 * 7)?;
                let days: Vec<_> = (0..34*7).rev().map(|age| {
                    let date = today.checked_sub_days(Days::new(age)).unwrap();
                    json!({"date":date.to_string(),"count":counts.get(&date).map_or(0, |x| x.total)})
                }).collect();
                Ok(json!({"days":days}))
            }
            "clear_cache" | "reset" => {
                let _guard = self.changes.lock().unwrap();
                self.sync.stop_all_actors();
                let accounts = self.db.list_accounts()?;
                if op == "reset" {
                    self.db.reset_to_defaults()?;
                    for account in accounts {
                        self.vault.delete(&account.credential_ref)?;
                    }
                    self.sync
                        .set_poll_interval_secs(AppSettings::default().default_poll_interval_secs);
                } else {
                    self.db.clear_mail_cache()?;
                }
                for path in ["images", "avatars", "attachments"] {
                    let path = self.data.join(path);
                    if path.is_dir() {
                        std::fs::remove_dir_all(path)?;
                    }
                }
                if op == "clear_cache" {
                    self.resume()?;
                }
                Ok(Value::Null)
            }
            "diag" => {
                let accounts = self.db.list_accounts()?;
                let data = json!({"version":env!("CARGO_PKG_VERSION"),"platform":"Android",
                    "accounts":accounts.iter().map(|a| json!({"provider":a.provider,
                        "state":a.sync_state.as_str().split(':').next(), "enabled":a.enabled,
                        "last_sync":a.last_sync_at})).collect::<Vec<_>>(),
                    "counts":self.db.counts_overview()?, "db_bytes":self.db.db_size_bytes()});
                Ok(json!(serde_json::to_string_pretty(&data)?))
            }
            "attachment" => {
                let att = self
                    .db
                    .get_attachment(id)?
                    .context("Attachment is unavailable")?;
                let path = self.runtime.block_on(
                    sync_engine::ensure_attachment_downloaded(&self.db, &self.vault, id),
                )?;
                Ok(json!({
                    "path": path.to_string_lossy(),
                    "filename": att.filename,
                    "mime": att.mime_type,
                }))
            }
            "image" => {
                let src = value["url"].as_str().context("Missing image URL")?;
                let path = self
                    .runtime
                    .block_on(sync_engine::image_fetch::fetch_or_cached(
                        src,
                        &self.data.join("images"),
                    ))?;
                Ok(json!(path))
            }
            "link" => {
                let url = value["url"].as_str().context("Missing link URL")?;
                let report = self
                    .runtime
                    .block_on(link_safety::check_link_safety(url.to_owned()));
                Ok(
                    json!({"url": report.url, "host":report.host, "scheme":report.scheme,
                    "level":format!("{:?}",report.level), "zh":report.summary_zh,"en":report.summary_en,
                    "ms":report.elapsed_ms,"items":report.items.into_iter().map(|item|
                        json!({"zh":item.label_zh,"en":item.label_en,"detail_zh":item.detail_zh,
                            "detail_en":item.detail_en,"level":format!("{:?}",item.severity)})).collect::<Vec<_>>()}),
                )
            }
            _ => bail!("Unknown iMail operation"),
        }
    }

    fn connect(&self, input: &Value, save: bool) -> Result<Value> {
        let kind: ProviderKind = serde_json::from_value(input["provider"].clone())?;
        let t = providers::template_for(kind);
        let mut email = providers::resolve_full_email(
            input["email"].as_str().unwrap_or(""),
            t.default_email_suffix,
        );
        let mut server = if kind == ProviderKind::NetEase163 {
            providers::netease_imap_server(&email)
                .unwrap_or_else(|| providers::default_server_config(kind))
        } else {
            providers::default_server_config(kind)
        };
        if kind == ProviderKind::CustomImap {
            server.imap_host = input["host"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_string();
            let port = input["port"]
                .as_str()
                .unwrap_or("993")
                .trim()
                .parse::<u16>()
                .context("Invalid TLS port")?;
            ensure!(
                !server.imap_host.is_empty() && port > 0,
                "IMAP host and TLS port are required"
            );
            server.imap_port = port;
        }
        let auth_kind = t.auth_kind;
        let (secret, display, count) = if kind == ProviderKind::Outlook {
            let tokens =
                self.runtime
                    .block_on(sync_engine::oauth::run_oauth_pkce_flow_with_browser(
                        kind,
                        providers::DEFAULT_OUTLOOK_CLIENT_ID,
                        None,
                        |url| platform::dispatch(json!({"event":"browser","url":url})),
                    ))?;
            let (profile_email, profile_name) =
                self.runtime
                    .block_on(sync_engine::microsoft_graph::fetch_profile_email(
                        &tokens.access_token,
                    ))?;
            email = profile_email
                .or(tokens.account_email)
                .context("Microsoft account email is unavailable")?;
            let display = profile_name
                .or(tokens.account_name)
                .unwrap_or_else(|| email.clone());
            (
                StoredSecret {
                    username: email.clone(),
                    secret: tokens.access_token,
                    refresh_token: tokens.refresh_token,
                    expires_at_ts: tokens.expires_at_ts,
                    oauth_client_id: None,
                    oauth_client_secret: None,
                },
                display,
                None,
            )
        } else {
            ensure!(
                email
                    .split_once('@')
                    .is_some_and(|(name, host)| !name.is_empty()
                        && host.contains('.')
                        && !host.contains('@'))
                    && !email.chars().any(char::is_whitespace),
                "Invalid email address"
            );
            let secret = providers::normalize_imap_secret(
                kind,
                auth_kind,
                input["secret"].as_str().unwrap_or_default(),
            );
            ensure!(
                !secret.is_empty(),
                "An app password or authorization code is required"
            );
            let (count, _) = self.runtime.block_on(sync_engine::verify_imap_inbox(
                &server, &email, auth_kind, &secret,
            ))?;
            (
                StoredSecret {
                    username: email.clone(),
                    secret,
                    refresh_token: None,
                    expires_at_ts: None,
                    oauth_client_id: None,
                    oauth_client_secret: None,
                },
                email.clone(),
                Some(count),
            )
        };
        if save {
            let _guard = self.changes.lock().unwrap();
            let existing = self
                .db
                .list_accounts()?
                .into_iter()
                .find(|a| a.email.eq_ignore_ascii_case(&email));
            ensure!(
                existing
                    .as_ref()
                    .is_none_or(|account| account.provider == kind),
                "Reconnect using the original provider for this address"
            );
            let id = existing
                .as_ref()
                .map(|a| a.id.clone())
                .unwrap_or_else(|| Uuid::new_v4().to_string());
            // Give a replacement credential a new reference so a stale sync actor cannot overwrite it.
            let credential_ref = Uuid::new_v4().to_string();
            let account = Account {
                id: id.clone(),
                provider: kind,
                email: email.clone(),
                display_name: display,
                auth_kind,
                server,
                sync_state: SyncState::Idle,
                enabled: true,
                notifications_enabled: existing.as_ref().is_none_or(|a| a.notifications_enabled),
                credential_ref: credential_ref.clone(),
                unread_count: 0,
                last_sync_at: Some(Utc::now()),
            };
            self.vault.save(&credential_ref, &secret)?;
            self.sync.stop_account_actor(&id);
            if let Err(error) = self.db.upsert_account(&account) {
                let _ = self.vault.delete(&credential_ref);
                let _ = self.resume();
                return Err(error);
            }
            if let Some(old) = existing {
                self.vault.delete(&old.credential_ref)?;
            }
            self.resume()?;
        }
        Ok(json!({"email":email,"count":count}))
    }
}

fn spans(input: &[InlineSpan]) -> Vec<Value> {
    input
        .iter()
        .map(|span| {
            json!({"text":span.text, "bold":span.bold,"italic":span.italic,
        "underline":span.underline,"strike":span.strikethrough,"code":span.code,
        "color":span.color_rgb,"href":span.href})
        })
        .collect()
}

fn align(value: TextAlign) -> &'static str {
    match value {
        TextAlign::Left => "left",
        TextAlign::Center => "center",
        TextAlign::Right => "right",
    }
}

fn length(value: Option<EmailLength>) -> Value {
    match value {
        Some(EmailLength::Pixels(px)) => json!({"px":px}),
        Some(EmailLength::Fraction(fraction)) => json!({"fraction":fraction}),
        None => Value::Null,
    }
}

fn layout(style: &EmailLayout) -> Value {
    json!({"kind":format!("{:?}",style.kind),"width":length(style.width),
        "max":length(style.max_width),"height":style.height_px,"padding":style.padding,
        "align":align(style.align),"border":style.border,"top":style.border_top,
        "bottom":style.border_bottom,"radius":style.radius})
}

fn blocks(input: &[SafeBlock]) -> Vec<Value> {
    input.iter().map(|block| match block {
        SafeBlock::Heading {level, spans:s, font_size_px, align:a} =>
            json!({"kind":"heading","level":level,"spans":spans(s),"size":font_size_px,"align":align(*a)}),
        SafeBlock::Paragraph {spans:s, font_size_px, align:a} =>
            json!({"kind":"text","spans":spans(s),"size":font_size_px,"align":align(*a)}),
        SafeBlock::BulletItem {spans:s} => json!({"kind":"bullet","spans":spans(s)}),
        SafeBlock::Quote {spans:s} => json!({"kind":"quote","spans":spans(s)}),
        SafeBlock::Code(text) => json!({"kind":"code","text":text}),
        SafeBlock::Button {text, href, domain, bg_rgb, text_rgb, align:a} =>
            json!({"kind":"button","text":text,"href":href,"domain":domain,"color":bg_rgb,"text_color":text_rgb,"align":align(*a)}),
        SafeBlock::Divider => json!({"kind":"line"}),
        SafeBlock::RemoteImage {src, alt, domain, href, width, height, max_width, align:a, radius, margin_y} =>
            json!({"kind":"image","url":src,"alt":alt,"domain":domain,"href":href,"width":length(*width),
                "height":length(*height),"max":length(*max_width),"align":align(*a),"radius":radius,"margin":margin_y}),
        SafeBlock::Layout {style, blocks:children} =>
            json!({"kind":"layout","style":layout(style),"blocks":blocks(children)}),
    }).collect()
}
