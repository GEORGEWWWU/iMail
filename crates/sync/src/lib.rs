use anyhow::{Context, Result, bail};
use domain::*;
use futures_util::StreamExt;
use rustls::pki_types::ServerName;
use security::{CredentialStore, StoredSecret};
use std::sync::Arc;
use std::time::Duration;
use storage::MailDatabase;
use tokio::net::TcpStream;
use tokio::sync::broadcast;
use tokio_rustls::TlsConnector;
use tracing::{info, warn};

struct XOAuth2Authenticator {
    payload: String,
}

impl async_imap::Authenticator for XOAuth2Authenticator {
    type Response = String;
    fn process(&mut self, _challenge: &[u8]) -> Self::Response {
        self.payload.clone()
    }
}

fn build_tls_connector() -> Result<TlsConnector> {
    let mut root_store = rustls::RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = rustls::ClientConfig::builder()
        .with_root_certificates(root_store)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

async fn connect_imap_tls(
    server: &ServerConfig,
    email: &str,
    auth_kind: AuthKind,
    secret: &StoredSecret,
) -> Result<async_imap::Session<tokio_rustls::client::TlsStream<TcpStream>>> {
    if !server.use_tls {
        bail!("Refusing non-TLS IMAP connection; TLS certificate validation is mandatory.");
    }
    let addr = format!("{}:{}", server.imap_host, server.imap_port);
    let tcp = tokio::time::timeout(Duration::from_secs(15), TcpStream::connect(&addr))
        .await
        .context("IMAP TCP connection timed out")??;

    let connector = build_tls_connector()?;
    let server_name = ServerName::try_from(server.imap_host.clone())
        .map_err(|_| anyhow::anyhow!("Invalid IMAP hostname: {}", server.imap_host))?;

    let tls_stream = tokio::time::timeout(
        Duration::from_secs(15),
        connector.connect(server_name, tcp),
    )
    .await
    .context("IMAP TLS handshake timed out")??;

    let client = async_imap::Client::new(tls_stream);
    let session = match auth_kind {
        AuthKind::OAuth2XOAuth2 => {
            let auth = XOAuth2Authenticator {
                payload: providers::build_xoauth2_string(email, &secret.secret),
            };
            client
                .authenticate("XOAUTH2", auth)
                .await
                .map_err(|(e, _)| anyhow::anyhow!("XOAUTH2 authentication failed: {e}"))?
        }
        AuthKind::AppPassword | AuthKind::ImapAuthCode => client
            .login(&secret.username, &secret.secret)
            .await
            .map_err(|(e, _)| anyhow::anyhow!("IMAP login failed: {e}"))?,
    };
    Ok(session)
}

/// Tests live IMAPS TLS connectivity & authentication without persisting any secrets to logs.
pub async fn test_imap_connection(
    server: &ServerConfig,
    email: &str,
    auth_kind: AuthKind,
    secret_str: &str,
) -> Result<String> {
    let secret = StoredSecret {
        username: email.to_string(),
        secret: secret_str.to_string(),
        refresh_token: None,
        expires_at_ts: None,
    };
    let mut session = connect_imap_tls(server, email, auth_kind, &secret).await?;
    let mbox = session
        .select("INBOX")
        .await
        .context("Failed to select INBOX")?;
    let summary = format!(
        "TLS 连接成功 · INBOX 共 {} 封邮件 (UIDVALIDITY={})",
        mbox.exists,
        mbox.uid_validity.unwrap_or(0)
    );
    let _ = session.logout().await;
    Ok(summary)
}

#[derive(Debug, Clone)]
pub struct NewMailNotice {
    pub msg_id: String,
    pub account_email: String,
    pub from_name: String,
    pub from_addr: String,
    pub subject: String,
    pub snippet: String,
    pub avatar_path: Option<std::path::PathBuf>,
}

fn cache_sender_avatar(
    db: &MailDatabase,
    from_addr: &str,
    avatar_bytes: Option<(String, Vec<u8>)>,
) -> Option<std::path::PathBuf> {
    let data_dir = db.db_path().parent()?;
    let avatar_dir = data_dir.join("avatars");
    let safe_key: String = from_addr
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if safe_key.is_empty() {
        return None;
    }

    if let Some((ext, bytes)) = avatar_bytes {
        let _ = std::fs::create_dir_all(&avatar_dir);
        let path = avatar_dir.join(format!("{safe_key}.{ext}"));
        if std::fs::write(&path, bytes).is_ok() {
            return Some(path);
        }
    }

    // Reuse previously cached avatar if present
    for ext in ["png", "jpg"] {
        let candidate = avatar_dir.join(format!("{safe_key}.{ext}"));
        if candidate.exists() {
            return Some(candidate);
        }
    }
    None
}

/// Performs incremental UID sync for an account's INBOX and stores headers/bodies into SQLite.
/// Returns newly arrived unread notices (only on incremental syncs after initial pull so first login never spams).
pub async fn sync_account_inbox(
    account: &Account,
    db: &MailDatabase,
    creds: &CredentialStore,
) -> Result<(usize, Vec<NewMailNotice>)> {
    let Some(secret) = creds.load(&account.credential_ref)? else {
        db.update_account_sync_state(&account.id, &SyncState::AuthExpired)?;
        bail!("Missing encrypted credential for account {}", account.id);
    };

    db.update_account_sync_state(&account.id, &SyncState::Syncing)?;

    let mut session = match connect_imap_tls(&account.server, &account.email, account.auth_kind, &secret).await {
        Ok(s) => s,
        Err(e) => {
            let msg = e.to_string();
            let st = if msg.to_ascii_lowercase().contains("auth") || msg.contains("LOGIN") {
                SyncState::AuthExpired
            } else {
                SyncState::Error(msg.clone())
            };
            let _ = db.update_account_sync_state(&account.id, &st);
            return Err(e);
        }
    };

    let mbox_info = session.select("INBOX").await.context("SELECT INBOX failed")?;
    let mut mb = db.get_or_create_inbox(&account.id)?;
    let had_prior_sync = mb.last_uid > 0;
    let remote_uid_validity = mbox_info.uid_validity.unwrap_or(1);

    if mb.uid_validity != remote_uid_validity && mb.last_uid > 0 {
        info!(account_id = %account.id, "UIDVALIDITY changed, rebuilding local mailbox cursor");
        db.reset_mailbox_for_uidvalidity(&mb.id, remote_uid_validity)?;
        mb.uid_validity = remote_uid_validity;
        mb.last_uid = 0;
    } else {
        mb.uid_validity = remote_uid_validity;
    }

    // Fetch newest UIDs (up to 40 on initial sync, or delta UIDs > last_uid)
    let fetch_range = if mb.last_uid > 0 {
        format!("{}:*", mb.last_uid + 1)
    } else if mbox_info.exists > 40 {
        format!("{}:*", mbox_info.exists.saturating_sub(39))
    } else {
        "1:*".to_string()
    };

    let mut synced = 0usize;
    let mut new_notices = Vec::new();
    let mut max_uid = mb.last_uid;

    if mbox_info.exists > 0 {
        let mut fetches = session
            .uid_fetch(&fetch_range, "(UID FLAGS BODY.PEEK[])")
            .await?;

        while let Some(item) = fetches.next().await {
            let fetch = match item {
                Ok(f) => f,
                Err(e) => {
                    warn!("Skipping malformed IMAP fetch item: {e}");
                    continue;
                }
            };
            let Some(uid) = fetch.uid else { continue };
            if uid <= mb.last_uid {
                continue;
            }
            let Some(raw) = fetch.body() else { continue };
            let internal_id = format!("{}-{}-{}", account.id, remote_uid_validity, uid);
            let Ok(parsed) = mime_reader::parse_raw_mime(raw, &internal_id) else {
                continue;
            };
            let mut is_read = false;
            let mut is_starred = false;
            for flag in fetch.flags() {
                match flag {
                    async_imap::types::Flag::Seen => is_read = true,
                    async_imap::types::Flag::Flagged => is_starred = true,
                    _ => {}
                }
            }

            let avatar_path = cache_sender_avatar(db, &parsed.from_addr, parsed.sender_avatar_bytes);

            let detail = MessageDetail {
                summary: MessageSummary {
                    id: internal_id.clone(),
                    account_id: account.id.clone(),
                    account_provider: account.provider,
                    account_email: account.email.clone(),
                    mailbox_id: mb.id.clone(),
                    uid_validity: remote_uid_validity,
                    uid,
                    message_id_header: parsed.message_id,
                    from_name: parsed.from_name.clone(),
                    from_addr: parsed.from_addr.clone(),
                    to_addr: parsed.to_addr,
                    subject: parsed.subject.clone(),
                    snippet: parsed.snippet.clone(),
                    date_ts: if parsed.date_ts > 0 {
                        parsed.date_ts
                    } else {
                        chrono::Utc::now().timestamp()
                    },
                    is_read,
                    is_starred,
                    is_archived: false,
                    has_attachments: !parsed.attachments.is_empty(),
                    body_cached: true,
                },
                body_text: parsed.body_text,
                body_html: parsed.body_html,
                attachments: parsed.attachments,
            };

            let was_newly_inserted = db.upsert_message(&detail)?;
            if was_newly_inserted && !is_read && had_prior_sync && account.notifications_enabled {
                new_notices.push(NewMailNotice {
                    msg_id: internal_id,
                    account_email: account.email.clone(),
                    from_name: parsed.from_name,
                    from_addr: parsed.from_addr,
                    subject: parsed.subject,
                    snippet: parsed.snippet,
                    avatar_path,
                });
            }
            if uid > max_uid {
                max_uid = uid;
            }
            synced += 1;
        }
    }

    mb.last_uid = max_uid;
    db.upsert_mailbox(&mb)?;
    db.update_account_sync_state(&account.id, &SyncState::ConnectedIdle)?;
    let _ = session.logout().await;
    Ok((synced, new_notices))
}

#[derive(Debug, Clone)]
pub enum SyncEvent {
    AccountUpdated(String),
    NewMessages(Vec<NewMailNotice>),
}

/// Manages isolated per-account background sync actors with graceful shutdown.
pub struct SyncManager {
    shutdown_tx: broadcast::Sender<()>,
    event_tx: broadcast::Sender<SyncEvent>,
}

impl SyncManager {
    pub fn new() -> Self {
        let (shutdown_tx, _) = broadcast::channel(8);
        let (event_tx, _) = broadcast::channel(64);
        Self {
            shutdown_tx,
            event_tx,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SyncEvent> {
        self.event_tx.subscribe()
    }

    pub fn spawn_account_actor(
        &self,
        rt: &tokio::runtime::Handle,
        account: Account,
        db: MailDatabase,
        creds: Arc<CredentialStore>,
    ) {
        if !account.enabled {
            return;
        }
        let mut shutdown_rx = self.shutdown_tx.subscribe();
        let event_tx = self.event_tx.clone();
        rt.spawn(async move {
            let mut backoff_secs = 5u64;
            loop {
                match sync_account_inbox(&account, &db, &creds).await {
                    Ok((_count, notices)) => {
                        backoff_secs = 5;
                        let _ = event_tx.send(SyncEvent::AccountUpdated(account.id.clone()));
                        if !notices.is_empty() {
                            let _ = event_tx.send(SyncEvent::NewMessages(notices));
                        }
                        let wait = Duration::from_secs(account.server.poll_interval_secs.max(60));
                        tokio::select! {
                            _ = tokio::time::sleep(wait) => {}
                            _ = shutdown_rx.recv() => break,
                        }
                    }
                    Err(err) => {
                        warn!(account_id = %account.id, error = %err, "Account sync error; backing off");
                        let _ = event_tx.send(SyncEvent::AccountUpdated(account.id.clone()));
                        let jitter: u64 = rand::random::<u64>() % 5;
                        let wait = Duration::from_secs((backoff_secs + jitter).min(300));
                        backoff_secs = (backoff_secs * 2).min(300);
                        tokio::select! {
                            _ = tokio::time::sleep(wait) => {}
                            _ = shutdown_rx.recv() => break,
                        }
                    }
                }
            }
            info!(account_id = %account.id, "Account sync actor stopped cleanly");
        });
    }

    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(());
    }
}

impl Default for SyncManager {
    fn default() -> Self {
        Self::new()
    }
}
