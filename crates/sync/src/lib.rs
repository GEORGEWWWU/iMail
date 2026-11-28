use anyhow::{Context, Result, bail};
use domain::*;
use futures_util::StreamExt;
use rustls::pki_types::ServerName;
use security::{CredentialStore, StoredSecret};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use storage::MailDatabase;
use tokio::net::TcpStream;
use tokio::sync::{broadcast, watch};
use tokio_rustls::TlsConnector;
use tracing::{debug, info, warn};

type ImapTlsSession = async_imap::Session<tokio_rustls::client::TlsStream<TcpStream>>;

const INITIAL_SYNC_LIMIT: u32 = 40;
const MIN_POLL_SECS: u64 = 15;
const MAX_POLL_SECS: u64 = 300;
const MAX_IDLE_WINDOW_SECS: u64 = 60;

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

fn needs_imap_id(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    lower.contains("163.com") || lower.contains("126.com") || lower.contains("yeah.net")
}

async fn connect_imap_tls(
    server: &ServerConfig,
    email: &str,
    auth_kind: AuthKind,
    secret: &StoredSecret,
) -> Result<ImapTlsSession> {
    if !server.use_tls {
        bail!("Refusing non-TLS IMAP connection; TLS certificate validation is mandatory.");
    }
    let addr = format!("{}:{}", server.imap_host, server.imap_port);
    let tcp = tokio::time::timeout(Duration::from_secs(15), TcpStream::connect(&addr))
        .await
        .context("IMAP TCP connection timed out")??;
    let _ = tcp.set_nodelay(true);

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
    let mut session = match auth_kind {
        AuthKind::OAuth2XOAuth2 => {
            let auth = XOAuth2Authenticator {
                payload: providers::build_xoauth2_string(email, &secret.secret),
            };
            tokio::time::timeout(Duration::from_secs(15), client.authenticate("XOAUTH2", auth))
                .await
                .context("XOAUTH2 authentication timed out")?
                .map_err(|(e, _)| anyhow::anyhow!("XOAUTH2 authentication failed: {e}"))?
        }
        AuthKind::AppPassword | AuthKind::ImapAuthCode => {
            tokio::time::timeout(
                Duration::from_secs(15),
                client.login(&secret.username, &secret.secret),
            )
            .await
            .context("IMAP login timed out")?
            .map_err(|(e, _)| anyhow::anyhow!("IMAP login failed: {e}"))?
        }
    };

    // NetEase 163/126/yeah.net requires RFC 2971 IMAP ID before SELECT INBOX.
    if needs_imap_id(&server.imap_host) {
        let _ = tokio::time::timeout(
            Duration::from_secs(5),
            session.id([
                ("name", Some("iMail")),
                ("version", Some("1.0.0")),
                ("vendor", Some("iMail")),
            ]),
        )
        .await;
    }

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
    let mbox = tokio::time::timeout(Duration::from_secs(15), session.select("INBOX"))
        .await
        .context("SELECT INBOX timed out")?
        .context("Failed to select INBOX")?;
    let summary = format!(
        "TLS 连接成功 · INBOX 共 {} 封邮件 (UIDVALIDITY={})",
        mbox.exists,
        mbox.uid_validity.unwrap_or(0)
    );
    let _ = tokio::time::timeout(Duration::from_secs(5), session.logout()).await;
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

    for ext in ["png", "jpg"] {
        let candidate = avatar_dir.join(format!("{safe_key}.{ext}"));
        if candidate.exists() {
            return Some(candidate);
        }
    }
    None
}

/// Computes the IMAP sequence-number range for the newest `limit` messages on initial sync.
fn initial_seq_range(exists: u32, limit: u32) -> String {
    if exists > limit && limit > 0 {
        format!("{}:*", exists.saturating_sub(limit - 1))
    } else {
        "1:*".to_string()
    }
}

/// Formats a sorted list of UIDs into a compact RFC 3501 sequence set (e.g. "101:103,107").
fn format_uid_set(uids: &[u32]) -> String {
    if uids.is_empty() {
        return String::new();
    }
    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();

    let mut parts = Vec::new();
    let mut start = sorted[0];
    let mut prev = sorted[0];
    for &u in &sorted[1..] {
        if u == prev + 1 {
            prev = u;
        } else {
            if start == prev {
                parts.push(start.to_string());
            } else {
                parts.push(format!("{start}:{prev}"));
            }
            start = u;
            prev = u;
        }
    }
    if start == prev {
        parts.push(start.to_string());
    } else {
        parts.push(format!("{start}:{prev}"));
    }
    parts.join(",")
}

/// Fetches only new INBOX messages on an already-authenticated IMAPS session.
/// Uses sequence-based fetch on initial pull (exact newest N messages regardless of UID magnitude)
/// and UIDNEXT + lightweight UID probe on incremental syncs to avoid re-downloading bodies.
async fn fetch_inbox_delta(
    session: &mut ImapTlsSession,
    account: &Account,
    db: &MailDatabase,
) -> Result<(usize, Vec<NewMailNotice>)> {
    let mbox_info = tokio::time::timeout(Duration::from_secs(20), session.select("INBOX"))
        .await
        .context("SELECT INBOX timed out")?
        .context("SELECT INBOX failed")?;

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

    if mbox_info.exists == 0 {
        db.upsert_mailbox(&mb)?;
        return Ok((0, Vec::new()));
    }

    // Fast path for incremental sync: if server reports UIDNEXT <= last_uid + 1, no new messages exist.
    if mb.last_uid > 0 {
        if let Some(uid_next) = mbox_info.uid_next {
            if uid_next <= mb.last_uid.saturating_add(1) {
                return Ok((0, Vec::new()));
            }
        }
    }

    // Decide whether we do a sequence-based initial fetch or an incremental UID fetch.
    let incremental_uid_set: Option<String> = if mb.last_uid > 0 {
        let probe_range = format!("{}:*", mb.last_uid.saturating_add(1));
        let mut new_uids = Vec::new();
        {
            let mut probe = tokio::time::timeout(
                Duration::from_secs(20),
                session.uid_fetch(&probe_range, "UID"),
            )
            .await
            .context("UID probe timed out")??;

            while let Some(item) = probe.next().await {
                if let Ok(f) = item {
                    if let Some(uid) = f.uid {
                        if uid > mb.last_uid {
                            new_uids.push(uid);
                        }
                    }
                }
            }
        }
        if new_uids.is_empty() {
            return Ok((0, Vec::new()));
        }
        Some(format_uid_set(&new_uids))
    } else {
        None
    };

    let mut synced = 0usize;
    let mut new_notices = Vec::new();
    let mut max_uid = mb.last_uid;

    // Helper closure to process a single IMAP Fetch record into SQLite
    let mut process_fetch = |fetch: async_imap::types::Fetch| -> Result<()> {
        let Some(uid) = fetch.uid else { return Ok(()) };
        if uid <= mb.last_uid {
            return Ok(());
        }
        let Some(raw) = fetch.body() else { return Ok(()) };
        let internal_id = format!("{}-{}-{}", account.id, remote_uid_validity, uid);
        let Ok(parsed) = mime_reader::parse_raw_mime(raw, &internal_id) else {
            return Ok(());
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
        Ok(())
    };

    if let Some(uid_set) = incremental_uid_set {
        let mut fetches = tokio::time::timeout(
            Duration::from_secs(45),
            session.uid_fetch(&uid_set, "(UID FLAGS BODY.PEEK[])"),
        )
        .await
        .context("UID FETCH timed out")??;

        while let Some(item) = fetches.next().await {
            match item {
                Ok(f) => process_fetch(f)?,
                Err(e) => warn!("Skipping malformed IMAP fetch item: {e}"),
            }
        }
    } else {
        let seq_range = initial_seq_range(mbox_info.exists, INITIAL_SYNC_LIMIT);
        let mut fetches = tokio::time::timeout(
            Duration::from_secs(45),
            session.fetch(&seq_range, "(UID FLAGS BODY.PEEK[])"),
        )
        .await
        .context("Initial FETCH timed out")??;

        while let Some(item) = fetches.next().await {
            match item {
                Ok(f) => process_fetch(f)?,
                Err(e) => warn!("Skipping malformed IMAP fetch item: {e}"),
            }
        }
    }

    mb.last_uid = max_uid;
    db.upsert_mailbox(&mb)?;
    Ok((synced, new_notices))
}

fn classify_sync_error(err: &anyhow::Error) -> SyncState {
    let msg = err.to_string();
    let lower = msg.to_ascii_lowercase();
    if lower.contains("auth") || lower.contains("login") || lower.contains("credential") {
        SyncState::AuthExpired
    } else {
        SyncState::Error(msg)
    }
}

/// One-shot incremental UID sync for an account's INBOX and stores headers/bodies into SQLite.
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

    let mut session =
        match connect_imap_tls(&account.server, &account.email, account.auth_kind, &secret).await {
            Ok(s) => s,
            Err(e) => {
                let st = classify_sync_error(&e);
                let _ = db.update_account_sync_state(&account.id, &st);
                return Err(e);
            }
        };

    let result = fetch_inbox_delta(&mut session, account, db).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), session.logout()).await;

    match result {
        Ok(res) => {
            db.update_account_sync_state(&account.id, &SyncState::ConnectedIdle)?;
            Ok(res)
        }
        Err(e) => {
            let st = classify_sync_error(&e);
            let _ = db.update_account_sync_state(&account.id, &st);
            Err(e)
        }
    }
}

#[derive(Debug, Clone)]
pub enum SyncEvent {
    AccountUpdated(String),
    NewMessages(Vec<NewMailNotice>),
    SyncCompleted { account_id: String, fetched: usize },
}

async fn wait_for_stop(stop_rx: &mut watch::Receiver<bool>) {
    if *stop_rx.borrow() {
        return;
    }
    while stop_rx.changed().await.is_ok() {
        if *stop_rx.borrow() {
            return;
        }
    }
}

async fn wait_for_account_wake(wake_rx: &mut broadcast::Receiver<Option<String>>, account_id: &str) {
    loop {
        match wake_rx.recv().await {
            Ok(None) => return,
            Ok(Some(ref target)) if target == account_id => return,
            Ok(Some(_)) => continue,
            Err(broadcast::error::RecvError::Lagged(_)) => return,
            Err(broadcast::error::RecvError::Closed) => std::future::pending::<()>().await,
        }
    }
}

enum WaitOutcome {
    Shutdown,
    CheckNow { manual: bool },
    IdleUnsupported,
    ConnectionLost(String),
}

async fn wait_with_idle_or_poll(
    session: &mut Option<ImapTlsSession>,
    supports_idle: &mut bool,
    idle_enabled: bool,
    poll_secs: u64,
    account_id: &str,
    shutdown_rx: &mut broadcast::Receiver<()>,
    stop_rx: &mut watch::Receiver<bool>,
    wake_rx: &mut broadcast::Receiver<Option<String>>,
) -> WaitOutcome {
    if *supports_idle && idle_enabled {
        if let Some(sess) = session.take() {
            let mut idle = sess.idle();
            match tokio::time::timeout(Duration::from_secs(10), idle.init()).await {
                Ok(Ok(())) => {
                    let idle_window = Duration::from_secs(poll_secs.clamp(MIN_POLL_SECS, MAX_IDLE_WINDOW_SECS));
                    let mut should_shutdown = false;
                    let mut manual_wake = false;
                    let mut idle_res = None;

                    {
                        let (idle_fut, stop_src) = idle.wait_with_timeout(idle_window);
                        tokio::pin!(idle_fut);
                        tokio::select! {
                            res = &mut idle_fut => {
                                idle_res = Some(res);
                            }
                            _ = shutdown_rx.recv() => {
                                should_shutdown = true;
                                drop(stop_src);
                            }
                            _ = wait_for_stop(stop_rx) => {
                                should_shutdown = true;
                                drop(stop_src);
                            }
                            _ = wait_for_account_wake(wake_rx, account_id) => {
                                manual_wake = true;
                                drop(stop_src);
                                let _ = tokio::time::timeout(Duration::from_secs(2), &mut idle_fut).await;
                            }
                        }
                    }

                    if should_shutdown {
                        drop(idle);
                        return WaitOutcome::Shutdown;
                    }

                    if let Some(Err(e)) = idle_res {
                        return WaitOutcome::ConnectionLost(format!("IDLE stream error: {e}"));
                    }

                    match tokio::time::timeout(Duration::from_secs(10), idle.done()).await {
                        Ok(Ok(restored)) => {
                            *session = Some(restored);
                            if let Some(Ok(async_imap::extensions::idle::IdleResponse::NewData(_))) = idle_res {
                                debug!(account_id = %account_id, "IMAP IDLE pushed new mailbox activity!");
                            }
                            return WaitOutcome::CheckNow { manual: manual_wake };
                        }
                        Ok(Err(e)) => {
                            return WaitOutcome::ConnectionLost(format!("IDLE DONE failed: {e}"));
                        }
                        Err(_) => {
                            return WaitOutcome::ConnectionLost("IDLE DONE timed out".into());
                        }
                    }
                }
                Ok(Err(e)) => {
                    warn!(account_id = %account_id, error = %e, "Server rejected IMAP IDLE; falling back to fast polling");
                    *supports_idle = false;
                    return WaitOutcome::IdleUnsupported;
                }
                Err(_) => {
                    return WaitOutcome::ConnectionLost("IDLE init timed out".into());
                }
            }
        }
    }

    // Fast polling fallback (keeps persistent TLS session alive and checks every poll_secs)
    let wait = Duration::from_secs(poll_secs.clamp(MIN_POLL_SECS, MAX_POLL_SECS));
    tokio::select! {
        _ = tokio::time::sleep(wait) => WaitOutcome::CheckNow { manual: false },
        _ = shutdown_rx.recv() => WaitOutcome::Shutdown,
        _ = wait_for_stop(stop_rx) => WaitOutcome::Shutdown,
        _ = wait_for_account_wake(wake_rx, account_id) => WaitOutcome::CheckNow { manual: true },
    }
}

/// Manages isolated per-account real-time IMAP IDLE + fast-poll sync actors with graceful shutdown.
pub struct SyncManager {
    shutdown_tx: broadcast::Sender<()>,
    event_tx: broadcast::Sender<SyncEvent>,
    wake_tx: broadcast::Sender<Option<String>>,
    poll_interval_secs: Arc<AtomicU64>,
    actors: Mutex<HashMap<String, watch::Sender<bool>>>,
}

impl SyncManager {
    pub fn new() -> Self {
        Self::with_poll_interval(30)
    }

    pub fn with_poll_interval(poll_interval_secs: u64) -> Self {
        let (shutdown_tx, _) = broadcast::channel(8);
        let (event_tx, _) = broadcast::channel(128);
        let (wake_tx, _) = broadcast::channel(32);
        Self {
            shutdown_tx,
            event_tx,
            wake_tx,
            poll_interval_secs: Arc::new(AtomicU64::new(
                poll_interval_secs.clamp(MIN_POLL_SECS, MAX_POLL_SECS),
            )),
            actors: Mutex::new(HashMap::new()),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SyncEvent> {
        self.event_tx.subscribe()
    }

    pub fn poll_interval_secs(&self) -> u64 {
        self.poll_interval_secs.load(Ordering::Relaxed)
    }

    pub fn set_poll_interval_secs(&self, secs: u64) {
        let clamped = secs.clamp(MIN_POLL_SECS, MAX_POLL_SECS);
        self.poll_interval_secs.store(clamped, Ordering::Relaxed);
        // Wake running actors so new interval takes effect promptly
        let _ = self.wake_tx.send(None);
    }

    /// Immediately wakes one or all active account sync actors (interrupting IDLE cleanly).
    pub fn trigger_sync_now(&self, account_id: Option<String>) {
        let _ = self.wake_tx.send(account_id);
    }

    pub fn stop_account_actor(&self, account_id: &str) {
        if let Ok(mut map) = self.actors.lock() {
            if let Some(tx) = map.remove(account_id) {
                let _ = tx.send(true);
            }
        }
    }

    pub fn stop_all_actors(&self) {
        if let Ok(mut map) = self.actors.lock() {
            for (_, tx) in map.drain() {
                let _ = tx.send(true);
            }
        }
    }

    pub fn active_actor_count(&self) -> usize {
        self.actors.lock().map(|m| m.len()).unwrap_or(0)
    }

    pub fn has_actor(&self, account_id: &str) -> bool {
        self.actors
            .lock()
            .map(|m| m.contains_key(account_id))
            .unwrap_or(false)
    }

    pub fn ensure_account_actor(
        &self,
        rt: &tokio::runtime::Handle,
        account: Account,
        db: MailDatabase,
        creds: Arc<CredentialStore>,
    ) {
        if !account.enabled {
            self.stop_account_actor(&account.id);
            return;
        }
        if !self.has_actor(&account.id) {
            self.spawn_account_actor(rt, account, db, creds);
        }
    }

    pub fn spawn_account_actor(
        &self,
        rt: &tokio::runtime::Handle,
        account: Account,
        db: MailDatabase,
        creds: Arc<CredentialStore>,
    ) {
        self.stop_account_actor(&account.id);
        if !account.enabled {
            return;
        }

        let (stop_tx, mut stop_rx) = watch::channel(false);
        if let Ok(mut map) = self.actors.lock() {
            map.insert(account.id.clone(), stop_tx);
        }

        let mut shutdown_rx = self.shutdown_tx.subscribe();
        let mut wake_rx = self.wake_tx.subscribe();
        let event_tx = self.event_tx.clone();
        let poll_interval = self.poll_interval_secs.clone();

        rt.spawn(async move {
            let mut session: Option<ImapTlsSession> = None;
            let mut supports_idle = account.server.idle_enabled;
            let mut backoff_secs = 3u64;
            let mut consecutive_failures = 0u32;
            let mut pending_manual_ack = true; // First startup pull reports completion to UI

            loop {
                if *stop_rx.borrow() {
                    break;
                }

                // 1. Ensure an authenticated IMAPS TLS session is open
                if session.is_none() {
                    let secret = match creds.load(&account.credential_ref) {
                        Ok(Some(s)) => s,
                        Ok(None) => {
                            let _ = db.update_account_sync_state(&account.id, &SyncState::AuthExpired);
                            let _ = event_tx.send(SyncEvent::AccountUpdated(account.id.clone()));
                            if pending_manual_ack {
                                pending_manual_ack = false;
                                let _ = event_tx.send(SyncEvent::SyncCompleted {
                                    account_id: account.id.clone(),
                                    fetched: 0,
                                });
                            }
                            tokio::select! {
                                _ = tokio::time::sleep(Duration::from_secs(60)) => {}
                                _ = shutdown_rx.recv() => break,
                                _ = wait_for_stop(&mut stop_rx) => break,
                                _ = wait_for_account_wake(&mut wake_rx, &account.id) => {
                                    pending_manual_ack = true;
                                }
                            }
                            continue;
                        }
                        Err(e) => {
                            warn!(account_id = %account.id, error = %e, "Failed to load credential");
                            tokio::select! {
                                _ = tokio::time::sleep(Duration::from_secs(15)) => {}
                                _ = shutdown_rx.recv() => break,
                                _ = wait_for_stop(&mut stop_rx) => break,
                            }
                            continue;
                        }
                    };

                    if pending_manual_ack || consecutive_failures == 0 {
                        let _ = db.update_account_sync_state(&account.id, &SyncState::Syncing);
                    }

                    match connect_imap_tls(&account.server, &account.email, account.auth_kind, &secret).await {
                        Ok(mut s) => {
                            if account.server.idle_enabled && supports_idle {
                                if let Ok(Ok(caps)) = tokio::time::timeout(
                                    Duration::from_secs(10),
                                    s.capabilities(),
                                )
                                .await
                                {
                                    supports_idle = caps.has_str("IDLE");
                                    info!(
                                        account_id = %account.id,
                                        idle = supports_idle,
                                        "Connected IMAPS TLS session"
                                    );
                                }
                            }
                            session = Some(s);
                            backoff_secs = 3;
                            consecutive_failures = 0;
                        }
                        Err(err) => {
                            consecutive_failures = consecutive_failures.saturating_add(1);
                            let st = classify_sync_error(&err);
                            warn!(account_id = %account.id, error = %err, "IMAPS connect error; backing off");
                            let _ = db.update_account_sync_state(&account.id, &st);
                            let _ = event_tx.send(SyncEvent::AccountUpdated(account.id.clone()));
                            if pending_manual_ack {
                                pending_manual_ack = false;
                                let _ = event_tx.send(SyncEvent::SyncCompleted {
                                    account_id: account.id.clone(),
                                    fetched: 0,
                                });
                            }
                            let jitter: u64 = rand::random::<u64>() % 3;
                            let wait = Duration::from_secs((backoff_secs + jitter).min(60));
                            backoff_secs = (backoff_secs * 2).min(60);
                            tokio::select! {
                                _ = tokio::time::sleep(wait) => {}
                                _ = shutdown_rx.recv() => break,
                                _ = wait_for_stop(&mut stop_rx) => break,
                                _ = wait_for_account_wake(&mut wake_rx, &account.id) => {
                                    backoff_secs = 3;
                                    pending_manual_ack = true;
                                }
                            }
                            continue;
                        }
                    }
                }

                // 2. Fetch delta messages on the live persistent session
                let fetch_res = {
                    let s = session.as_mut().expect("session established");
                    fetch_inbox_delta(s, &account, &db).await
                };

                match fetch_res {
                    Ok((count, notices)) => {
                        backoff_secs = 3;
                        consecutive_failures = 0;
                        let _ = db.update_account_sync_state(&account.id, &SyncState::ConnectedIdle);
                        if count > 0 || pending_manual_ack {
                            let _ = event_tx.send(SyncEvent::AccountUpdated(account.id.clone()));
                        }
                        if !notices.is_empty() {
                            let _ = event_tx.send(SyncEvent::NewMessages(notices));
                        }
                        if pending_manual_ack {
                            pending_manual_ack = false;
                            let _ = event_tx.send(SyncEvent::SyncCompleted {
                                account_id: account.id.clone(),
                                fetched: count,
                            });
                        }
                    }
                    Err(err) => {
                        warn!(account_id = %account.id, error = %err, "INBOX delta fetch failed; reconnecting");
                        session = None;
                        consecutive_failures = consecutive_failures.saturating_add(1);
                        if consecutive_failures >= 2 {
                            let st = classify_sync_error(&err);
                            let _ = db.update_account_sync_state(&account.id, &st);
                            let _ = event_tx.send(SyncEvent::AccountUpdated(account.id.clone()));
                        }
                        if pending_manual_ack {
                            pending_manual_ack = false;
                            let _ = event_tx.send(SyncEvent::SyncCompleted {
                                account_id: account.id.clone(),
                                fetched: 0,
                            });
                        }
                        let wait = if consecutive_failures == 1 {
                            Duration::from_secs(1)
                        } else {
                            let jitter: u64 = rand::random::<u64>() % 3;
                            let w = Duration::from_secs((backoff_secs + jitter).min(60));
                            backoff_secs = (backoff_secs * 2).min(60);
                            w
                        };
                        tokio::select! {
                            _ = tokio::time::sleep(wait) => {}
                            _ = shutdown_rx.recv() => break,
                            _ = wait_for_stop(&mut stop_rx) => break,
                            _ = wait_for_account_wake(&mut wake_rx, &account.id) => {
                                pending_manual_ack = true;
                            }
                        }
                        continue;
                    }
                }

                // 3. Wait in real-time IMAP IDLE (or fast polling fallback) on the same live session
                let poll_secs = poll_interval.load(Ordering::Relaxed);
                match wait_with_idle_or_poll(
                    &mut session,
                    &mut supports_idle,
                    account.server.idle_enabled,
                    poll_secs,
                    &account.id,
                    &mut shutdown_rx,
                    &mut stop_rx,
                    &mut wake_rx,
                )
                .await
                {
                    WaitOutcome::Shutdown => break,
                    WaitOutcome::CheckNow { manual } => {
                        if manual {
                            pending_manual_ack = true;
                        }
                        // Loop immediately runs fetch_inbox_delta on the live session!
                    }
                    WaitOutcome::IdleUnsupported => {
                        session = None;
                    }
                    WaitOutcome::ConnectionLost(reason) => {
                        debug!(account_id = %account.id, reason = %reason, "Idle session closed; reconnecting");
                        session = None;
                        // Brief 1s pause before clean reconnect (no scary error state on routine server idle kicks)
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                            _ = shutdown_rx.recv() => break,
                            _ = wait_for_stop(&mut stop_rx) => break,
                            _ = wait_for_account_wake(&mut wake_rx, &account.id) => {
                                pending_manual_ack = true;
                            }
                        }
                    }
                }
            }

            if let Some(mut s) = session.take() {
                let _ = tokio::time::timeout(Duration::from_secs(2), s.logout()).await;
            }
            info!(account_id = %account.id, "Account real-time sync actor stopped cleanly");
        });
    }

    pub fn shutdown(&self) {
        self.stop_all_actors();
        let _ = self.shutdown_tx.send(());
    }
}

impl Default for SyncManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_seq_range_uses_sequence_numbers() {
        assert_eq!(initial_seq_range(0, 40), "1:*");
        assert_eq!(initial_seq_range(12, 40), "1:*");
        assert_eq!(initial_seq_range(40, 40), "1:*");
        assert_eq!(initial_seq_range(41, 40), "2:*");
        assert_eq!(initial_seq_range(500, 40), "461:*");
    }

    #[test]
    fn format_uid_set_compacts_contiguous_ranges() {
        assert_eq!(format_uid_set(&[]), "");
        assert_eq!(format_uid_set(&[42]), "42");
        assert_eq!(format_uid_set(&[105, 101, 102, 103, 107, 102]), "101:103,105,107");
    }

    #[test]
    fn sync_manager_clamps_poll_interval_and_tracks_stops() {
        let mgr = SyncManager::with_poll_interval(5);
        assert_eq!(mgr.poll_interval_secs(), MIN_POLL_SECS);
        mgr.set_poll_interval_secs(30);
        assert_eq!(mgr.poll_interval_secs(), 30);
        mgr.set_poll_interval_secs(9999);
        assert_eq!(mgr.poll_interval_secs(), MAX_POLL_SECS);
        assert_eq!(mgr.active_actor_count(), 0);
    }

    #[test]
    fn detects_netease_imap_id_hosts() {
        assert!(needs_imap_id("imap.163.com"));
        assert!(needs_imap_id("IMAP.126.COM"));
        assert!(needs_imap_id("imap.yeah.net"));
        assert!(!needs_imap_id("imap.qq.com"));
        assert!(!needs_imap_id("imap.gmail.com"));
    }
}
