pub mod image_fetch;
pub mod microsoft_graph;
pub mod oauth;
pub mod proxy;

use anyhow::{Context, Result, bail};
use domain::*;
use futures_util::StreamExt;
use imap_proto::{MailboxDatum, Response, Status};
use rustls::pki_types::ServerName;
use security::{CredentialStore, StoredSecret};
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use storage::MailDatabase;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{broadcast, watch};
use tokio_rustls::TlsConnector;
use tracing::{debug, info, warn};

type ImapTlsSession = async_imap::Session<tokio_rustls::client::TlsStream<TcpStream>>;

#[derive(Debug, thiserror::Error)]
#[error("Mail server rejected the credentials")]
pub struct AuthenticationRejected;

pub(crate) const INITIAL_SYNC_LIMIT: u32 = 40;
const MIN_POLL_SECS: u64 = 15;
const MAX_POLL_SECS: u64 = 300;

struct XOAuth2Authenticator {
    payload: String,
    sent: bool,
}

impl async_imap::Authenticator for XOAuth2Authenticator {
    type Response = String;
    fn process(&mut self, _challenge: &[u8]) -> Self::Response {
        if !self.sent {
            self.sent = true;
            self.payload.clone()
        } else {
            // Per RFC 7628 / Microsoft & Google XOAUTH2 spec, acknowledge an error challenge
            // with an empty response so the server terminates with a tagged NO instead of stalling.
            String::new()
        }
    }
}

pub(crate) fn build_tls_connector() -> Result<TlsConnector> {
    let mut root_store = rustls::RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = rustls::ClientConfig::builder()
        .with_root_certificates(root_store)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

fn needs_imap_id(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    [".163.com", ".126.com", ".yeah.net"]
        .iter()
        .any(|suffix| lower.ends_with(suffix))
}

async fn force_refresh_secret(
    account: &Account,
    creds: &CredentialStore,
    mut secret: StoredSecret,
) -> Option<StoredSecret> {
    if account.auth_kind != AuthKind::OAuth2XOAuth2 {
        return None;
    }
    let effective_cid = secret
        .oauth_client_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| providers::default_oauth_client_id(account.provider))?;
    let rt = secret.refresh_token.as_deref().filter(|s| !s.is_empty())?;
    let refreshed = oauth::refresh_oauth_token(
        account.provider,
        effective_cid,
        secret.oauth_client_secret.as_deref(),
        rt,
    )
    .await
    .ok()?;
    secret.secret = refreshed.access_token;
    if let Some(new_rt) = refreshed.refresh_token {
        secret.refresh_token = Some(new_rt);
    }
    secret.expires_at_ts = refreshed.expires_at_ts;
    let _ = creds.save(&account.credential_ref, &secret);
    Some(secret)
}

async fn resolve_fresh_secret(
    account: &Account,
    creds: &CredentialStore,
) -> Result<Option<StoredSecret>> {
    let Some(secret) = creds.load(&account.credential_ref)? else {
        return Ok(None);
    };
    if account.auth_kind == AuthKind::OAuth2XOAuth2 {
        let needs_refresh = secret
            .expires_at_ts
            .map(|exp| exp <= chrono::Utc::now().timestamp() + 300)
            .unwrap_or(false);
        if needs_refresh {
            if let Some(updated) = force_refresh_secret(account, creds, secret.clone()).await {
                return Ok(Some(updated));
            }
        }
    }
    Ok(Some(secret))
}

async fn connect_imap_tls(
    server: &ServerConfig,
    email: &str,
    auth_kind: AuthKind,
    secret: &StoredSecret,
) -> Result<ImapTlsSession> {
    let mut last_err = None;
    for attempt in 0..3u32 {
        match connect_imap_tls_once(server, email, auth_kind, secret).await {
            Ok(session) => return Ok(session),
            Err(err) => {
                if err.is::<AuthenticationRejected>() {
                    return Err(err);
                }
                warn!(
                    host = %server.imap_host,
                    attempt = attempt + 1,
                    error = %err,
                    "Transient IMAP TLS connect failure; retrying"
                );
                last_err = Some(err);
                if attempt < 2 {
                    let delay_ms = if attempt == 0 { 300 } else { 800 };
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("IMAP connection failed")))
}

async fn connect_imap_tls_once(
    server: &ServerConfig,
    email: &str,
    auth_kind: AuthKind,
    secret: &StoredSecret,
) -> Result<ImapTlsSession> {
    if !server.use_tls {
        bail!("Refusing non-TLS IMAP connection; TLS certificate validation is mandatory.");
    }
    let tcp = proxy::connect_tcp(&server.imap_host, server.imap_port)
        .await
        .context("IMAP TCP connection failed")?;

    let connector = build_tls_connector()?;
    let server_name = ServerName::try_from(server.imap_host.clone())
        .map_err(|_| anyhow::anyhow!("Invalid IMAP hostname: {}", server.imap_host))?;

    let tls_stream =
        tokio::time::timeout(Duration::from_secs(15), connector.connect(server_name, tcp))
            .await
            .context("IMAP TLS handshake timed out")??;

    authenticate_imap(tls_stream, &server.imap_host, email, auth_kind, secret).await
}

async fn authenticate_imap<T>(
    stream: T,
    host: &str,
    email: &str,
    auth_kind: AuthKind,
    secret: &StoredSecret,
) -> Result<async_imap::Session<T>>
where
    T: AsyncRead + AsyncWrite + Unpin + std::fmt::Debug + Send,
{
    let mut client = async_imap::Client::new(stream);
    read_imap_greeting(&mut client).await?;
    let mut session = match auth_kind {
        AuthKind::OAuth2XOAuth2 => {
            let auth = XOAuth2Authenticator {
                payload: providers::build_xoauth2_string(email, &secret.secret),
                sent: false,
            };
            tokio::time::timeout(
                Duration::from_secs(15),
                client.authenticate("XOAUTH2", auth),
            )
            .await
            .context("XOAUTH2 authentication timed out")?
            .map_err(|(e, _)| login_error(e, "XOAUTH2", host))?
        }
        AuthKind::AppPassword | AuthKind::ImapAuthCode => tokio::time::timeout(
            Duration::from_secs(15),
            client.login(&secret.username, &secret.secret),
        )
        .await
        .context("IMAP login timed out")?
        .map_err(|(e, _)| login_error(e, "IMAP LOGIN", host))?,
    };

    // NetEase uses RFC 2971 client identification before granting inbox access.
    if needs_imap_id(host) {
        let id = tokio::time::timeout(
            Duration::from_secs(5),
            session.id([
                ("name", Some("iMail")),
                ("version", Some(env!("CARGO_PKG_VERSION"))),
                ("vendor", Some("iMail")),
            ]),
        )
        .await
        .context("IMAP ID timed out")?;
        if auth_kind == AuthKind::ImapAuthCode
            && ["imap.163.com", "imap.126.com", "imap.yeah.net"]
                .iter()
                .any(|official_host| host.eq_ignore_ascii_case(official_host))
        {
            id.context("NetEase IMAP ID failed")?;
        }
    }

    Ok(session)
}

async fn read_imap_greeting<T>(client: &mut async_imap::Client<T>) -> Result<()>
where
    T: AsyncRead + AsyncWrite + Unpin + std::fmt::Debug + Send,
{
    // QQ can finish TLS before its IMAP worker is ready to accept commands.
    let greeting = tokio::time::timeout(Duration::from_secs(15), client.read_response())
        .await
        .context("IMAP server greeting timed out")?
        .map_err(|_| anyhow::anyhow!("Could not read IMAP server greeting"))?;
    if !matches!(
        greeting.as_ref().map(|response| response.parsed()),
        Some(Response::Data {
            status: Status::Ok,
            ..
        })
    ) {
        bail!("IMAP server did not greet the client with OK");
    }
    Ok(())
}

/// Tests live IMAPS TLS connectivity & authentication without persisting any secrets to logs.
pub async fn test_imap_connection(
    server: &ServerConfig,
    email: &str,
    auth_kind: AuthKind,
    secret_str: &str,
) -> Result<String> {
    let (exists, uid_validity) = verify_imap_inbox(server, email, auth_kind, secret_str).await?;
    Ok(format!(
        "TLS 连接成功 · INBOX 共 {exists} 封邮件 (UIDVALIDITY={})",
        uid_validity.unwrap_or(0)
    ))
}

pub async fn verify_imap_inbox(
    server: &ServerConfig,
    email: &str,
    auth_kind: AuthKind,
    secret_str: &str,
) -> Result<(u32, Option<u32>)> {
    let secret = StoredSecret {
        username: email.to_string(),
        secret: secret_str.to_string(),
        refresh_token: None,
        expires_at_ts: None,
        oauth_client_id: None,
        oauth_client_secret: None,
    };
    let mut session = connect_imap_tls(server, email, auth_kind, &secret).await?;
    let mbox = examine_inbox(&mut session).await?;
    let _ = tokio::time::timeout(Duration::from_secs(5), session.logout()).await;
    Ok((mbox.exists, mbox.uid_validity))
}

#[derive(Debug, Clone)]
pub struct NewMailNotice {
    pub msg_id: String,
    pub provider: ProviderKind,
    pub account_email: String,
    pub from_name: String,
    pub from_addr: String,
    pub subject: String,
    pub snippet: String,
    pub avatar_path: Option<std::path::PathBuf>,
}

pub(crate) fn cache_parsed_attachments(
    db: &MailDatabase,
    attachments: &mut [domain::Attachment],
    blobs: Vec<(String, Vec<u8>)>,
) {
    let Some(data_dir) = db.db_path().parent() else {
        return;
    };
    let root = data_dir.join("attachments");
    let map: HashMap<String, Vec<u8>> = blobs.into_iter().collect();
    for att in attachments.iter_mut() {
        if let Some(bytes) = map.get(&att.id) {
            let safe_name = security::sanitize_filename(&att.filename);
            let dir = root.join(&att.id);
            if std::fs::create_dir_all(&dir).is_ok() {
                let dest = dir.join(&safe_name);
                if std::fs::write(&dest, bytes).is_ok() {
                    att.downloaded_path = Some(dest.to_string_lossy().into_owned());
                }
            }
        }
    }
}

/// Ensures an attachment is available locally on disk.
/// Returns the cached path immediately if present; otherwise fetches the parent message
/// on demand (IMAP `UID FETCH` or Microsoft Graph `$value`), caches all its attachments,
/// updates SQLite, and returns the local file path.
pub async fn ensure_attachment_downloaded(
    db: &MailDatabase,
    creds: &CredentialStore,
    attachment_id: &str,
) -> Result<std::path::PathBuf> {
    let att = db
        .get_attachment(attachment_id)?
        .context("附件记录不存在")?;
    if let Some(ref existing) = att.downloaded_path {
        let p = std::path::PathBuf::from(existing);
        if p.is_file() {
            return Ok(p);
        }
    }
    let detail = db
        .get_message_detail(&att.message_id)?
        .context("所属邮件不存在")?;
    let account = db
        .list_accounts()?
        .into_iter()
        .find(|a| a.id == detail.summary.account_id)
        .context("所属邮箱账号不可用")?;
    let secret = resolve_fresh_secret(&account, creds)
        .await?
        .ok_or(AuthenticationRejected)?;

    let raw_mime = if account.provider == ProviderKind::Outlook
        && account.auth_kind == AuthKind::OAuth2XOAuth2
    {
        if detail.summary.message_id_header.is_empty() {
            bail!("该邮件缺少 Message-ID，无法从服务器补拉附件");
        }
        match microsoft_graph::fetch_raw_mime_by_internet_id(
            &secret.secret,
            &detail.summary.message_id_header,
        )
        .await
        {
            Ok(bytes) => bytes,
            Err(err) if err.is::<AuthenticationRejected>() => {
                let refreshed = force_refresh_secret(&account, creds, secret)
                    .await
                    .ok_or(AuthenticationRejected)?;
                microsoft_graph::fetch_raw_mime_by_internet_id(
                    &refreshed.secret,
                    &detail.summary.message_id_header,
                )
                .await?
            }
            Err(err) => return Err(err),
        }
    } else {
        let mut session =
            connect_imap_tls(&account.server, &account.email, account.auth_kind, &secret).await?;
        let _ = examine_inbox(&mut session).await?;
        let uid = detail.summary.uid;
        let query = uid.to_string();
        let mut raw_opt: Option<Vec<u8>> = None;
        tokio::time::timeout(Duration::from_secs(45), async {
            let mut fetches = session.uid_fetch(&query, "BODY.PEEK[]").await?;
            while let Some(item) = fetches.next().await {
                if let Ok(fetch) = item {
                    if let Some(body) = fetch.body() {
                        raw_opt = Some(body.to_vec());
                        break;
                    }
                }
            }
            Ok::<_, anyhow::Error>(())
        })
        .await
        .context("下载附件超时")??;
        let _ = tokio::time::timeout(Duration::from_secs(5), session.logout()).await;
        raw_opt.context("服务器上未找到该邮件的附件内容")?
    };

    let parsed = mime_reader::parse_raw_mime(&raw_mime, &detail.summary.id)?;
    let blob_map: HashMap<String, Vec<u8>> = parsed.attachment_blobs.into_iter().collect();
    let data_dir = db.db_path().parent().context("无法确定数据目录")?;
    let root = data_dir.join("attachments");

    let mut target_path: Option<std::path::PathBuf> = None;
    for existing_att in &detail.attachments {
        let matched = parsed
            .attachments
            .iter()
            .find(|p| p.filename == existing_att.filename && p.size_bytes == existing_att.size_bytes)
            .or_else(|| parsed.attachments.iter().find(|p| p.filename == existing_att.filename));
        if let Some(m) = matched {
            if let Some(bytes) = blob_map.get(&m.id) {
                let safe_name = security::sanitize_filename(&existing_att.filename);
                let dir = root.join(&existing_att.id);
                std::fs::create_dir_all(&dir)?;
                let dest = dir.join(&safe_name);
                std::fs::write(&dest, bytes)?;
                let path_str = dest.to_string_lossy().into_owned();
                db.update_attachment_path(&existing_att.id, &path_str)?;
                if existing_att.id == att.id {
                    target_path = Some(dest);
                }
            }
        }
    }

    target_path.context("未在邮件原文中找到匹配的附件数据")
}

pub(crate) fn cache_sender_avatar(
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
        if prev.checked_add(1) == Some(u) {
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

// QQ adds a trailing space to UID-only FETCH replies. SEARCH avoids that reply
// format and transfers only identifiers. Read the command's tagged result as well
// because async-imap's uid_search treats tagged NO/BAD as an empty result.
async fn search_uids<T>(
    session: &mut async_imap::Session<T>,
    query: &str,
    provider: ProviderKind,
) -> Result<BTreeSet<u32>>
where
    T: AsyncRead + AsyncWrite + Unpin + std::fmt::Debug + Send,
{
    tokio::time::timeout(Duration::from_secs(20), async {
        let tag = session.run_command(format!("UID SEARCH {query}")).await?;
        let mut uids = BTreeSet::new();
        let mut got_search_response = false;
        while let Some(response) = session
            .read_response()
            .await
            .map_err(|_| anyhow::anyhow!("Invalid IMAP UID SEARCH response"))?
        {
            match response.parsed() {
                Response::MailboxData(MailboxDatum::Search(found)) => {
                    got_search_response = true;
                    uids.extend(found);
                }
                Response::Done {
                    tag: response_tag,
                    status,
                    ..
                } if response_tag == &tag => {
                    // iCloud can omit the untagged SEARCH reply when no UIDs match.
                    if *status == Status::Ok
                        && (got_search_response || provider == ProviderKind::ICloud)
                    {
                        return Ok(uids);
                    }
                    bail!("UID SEARCH returned no usable search result ({status:?})");
                }
                Response::Data {
                    status: Status::Bye,
                    ..
                } => break,
                _ => {}
            }
        }
        bail!("IMAP connection closed during UID SEARCH");
    })
    .await
    .context("UID SEARCH timed out")?
}

/// Fetches new mail on an already-selected INBOX. UIDNEXT and EXISTS are only
/// snapshots from EXAMINE, so every check queries the current UIDs directly.
async fn fetch_inbox_delta<T>(
    session: &mut async_imap::Session<T>,
    mbox_info: &async_imap::types::Mailbox,
    account: &Account,
    db: &MailDatabase,
) -> Result<(usize, Vec<NewMailNotice>)>
where
    T: AsyncRead + AsyncWrite + Unpin + std::fmt::Debug + Send,
{
    let mut mb = db.get_or_create_inbox(&account.id)?;
    let remote_uid_validity = mbox_info.uid_validity.context("INBOX has no UIDVALIDITY")?;

    if mb.uid_validity != remote_uid_validity && mb.last_uid > 0 {
        info!(account_id = %account.id, "UIDVALIDITY changed, rebuilding local mailbox cursor");
        db.reset_mailbox_for_uidvalidity(&mb.id, remote_uid_validity)?;
        mb.last_uid = 0;
    }
    mb.uid_validity = remote_uid_validity;
    let had_prior_sync = mb.last_uid > 0;

    let query = if had_prior_sync {
        // In IMAP a reversed range n:* may match the last existing message
        // even when it is older than n. Filter the search results below.
        format!("UID {}:*", u64::from(mb.last_uid) + 1)
    } else if mbox_info.exists > INITIAL_SYNC_LIMIT {
        initial_seq_range(mbox_info.exists, INITIAL_SYNC_LIMIT)
    } else {
        "ALL".to_string()
    };
    let mut uids = if mb.last_uid == u32::MAX {
        BTreeSet::new()
    } else {
        search_uids(session, &query, account.provider).await?
    };
    uids.retain(|uid| *uid > mb.last_uid);
    if !had_prior_sync {
        while uids.len() > INITIAL_SYNC_LIMIT as usize {
            uids.pop_first();
        }
    }

    let mut synced = 0usize;
    let mut new_notices = Vec::new();
    let mut max_uid = mb.last_uid;

    let mut process_fetch = |uid, raw: &[u8], fetch: &async_imap::types::Fetch| -> Result<()> {
        max_uid = max_uid.max(uid);
        let internal_id = format!("{}-{}-{}", account.id, remote_uid_validity, uid);
        let parsed = match mime_reader::parse_raw_mime(raw, &internal_id) {
            Ok(parsed) => parsed,
            Err(e) => {
                warn!(account_id = %account.id, uid, error = %e, "Skipping unreadable MIME");
                return Ok(());
            }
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
        let mut attachments = parsed.attachments;
        cache_parsed_attachments(db, &mut attachments, parsed.attachment_blobs);

        // Prefer IMAP server arrival time (INTERNALDATE) so emails with missing/malformed
        // Date headers never fall back to sync time and jump to the top of the inbox.
        let date_ts = fetch
            .internal_date()
            .map(|dt| dt.timestamp())
            .filter(|&ts| ts > 0)
            .or_else(|| (parsed.date_ts > 0).then_some(parsed.date_ts))
            .unwrap_or(0);

        let has_attachments = !attachments.is_empty();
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
                date_ts,
                is_read,
                is_starred,
                is_archived: false,
                has_attachments,
                body_cached: true,
            },
            body_text: parsed.body_text,
            body_html: parsed.body_html,
            attachments,
        };

        let was_newly_inserted = db.upsert_message(&detail)?;
        if was_newly_inserted && !is_read && had_prior_sync && account.notifications_enabled {
            new_notices.push(NewMailNotice {
                msg_id: internal_id,
                provider: account.provider,
                account_email: account.email.clone(),
                from_name: parsed.from_name,
                from_addr: parsed.from_addr,
                subject: parsed.subject,
                snippet: parsed.snippet,
                avatar_path,
            });
        }
        synced += 1;
        Ok(())
    };

    let uids: Vec<_> = uids.into_iter().collect();
    for batch in uids.chunks(INITIAL_SYNC_LIMIT as usize) {
        let mut missing: BTreeSet<_> = batch.iter().copied().collect();
        let uid_set = format_uid_set(batch);
        tokio::time::timeout(Duration::from_secs(45), async {
            let mut fetches = session
                .uid_fetch(&uid_set, "(UID FLAGS INTERNALDATE BODY.PEEK[])")
                .await?;
            while let Some(item) = fetches.next().await {
                // The dependency's parse errors can contain the raw server buffer.
                let fetch = item.map_err(|_| anyhow::anyhow!("Invalid IMAP FETCH response"))?;
                if let (Some(uid), Some(raw)) = (fetch.uid, fetch.body()) {
                    if missing.remove(&uid) {
                        process_fetch(uid, raw, &fetch)?;
                    }
                }
            }
            Ok::<_, anyhow::Error>(())
        })
        .await
        .context("UID FETCH timed out")??;

        if !missing.is_empty() {
            // Messages may be removed by another client between SEARCH and FETCH.
            let remaining = search_uids(
                session,
                &format!(
                    "UID {}",
                    format_uid_set(&missing.iter().copied().collect::<Vec<_>>(),)
                ),
                account.provider,
            )
            .await?;
            if !remaining.is_disjoint(&missing) {
                bail!("IMAP server did not return the body of a requested message");
            }
        }
    }

    mb.last_uid = max_uid;
    db.upsert_mailbox(&mb)?;
    Ok((synced, new_notices))
}

fn login_error(error: async_imap::error::Error, command: &str, host: &str) -> anyhow::Error {
    match error {
        async_imap::error::Error::No(reason) => {
            let lower = reason.to_ascii_lowercase();
            if [
                "authenticationfailed",
                "invalid credentials",
                "invalid password",
                "invalid authorization code",
            ]
            .iter()
            .any(|marker| lower.contains(marker))
                || (needs_imap_id(host)
                    && (lower.starts_with("login fail") || lower.starts_with("authentication failed")))
            {
                return AuthenticationRejected.into();
            }
            anyhow::anyhow!("{command} failed: {}", reason.trim())
        }
        async_imap::error::Error::Bad(reason) => {
            anyhow::anyhow!("{command} bad response: {}", reason.trim())
        }
        other => anyhow::anyhow!("{command} failed: {other}"),
    }
}

fn classify_sync_error(err: &anyhow::Error) -> SyncState {
    if err.is::<AuthenticationRejected>() {
        SyncState::AuthExpired
    } else {
        SyncState::Error(err.to_string())
    }
}

async fn examine_inbox<T>(session: &mut async_imap::Session<T>) -> Result<async_imap::types::Mailbox>
where
    T: AsyncRead + AsyncWrite + Unpin + std::fmt::Debug + Send,
{
    tokio::time::timeout(Duration::from_secs(20), session.examine("INBOX"))
        .await
        .context("EXAMINE INBOX timed out")?
        .map_err(|error| match error {
            async_imap::error::Error::No(reason) | async_imap::error::Error::Bad(reason) => {
                anyhow::anyhow!("Could not open INBOX: {}", reason.trim())
            }
            _ => anyhow::anyhow!("Could not open INBOX"),
        })
}

/// One-shot incremental UID sync for an account's INBOX and stores headers/bodies into SQLite.
/// Returns newly arrived unread notices (only on incremental syncs after initial pull so first login never spams).
pub async fn sync_account_inbox(
    account: &Account,
    db: &MailDatabase,
    creds: &CredentialStore,
) -> Result<(usize, Vec<NewMailNotice>)> {
    let Some(secret) = resolve_fresh_secret(account, creds).await? else {
        db.update_account_sync_state(&account.id, &SyncState::AuthExpired)?;
        bail!("Missing encrypted credential for account {}", account.id);
    };

    db.update_account_sync_state(&account.id, &SyncState::Syncing)?;

    if account.provider == ProviderKind::Outlook && account.auth_kind == AuthKind::OAuth2XOAuth2 {
        let res = sync_outlook_graph_with_refresh(account, db, creds, secret).await;
        match res {
            Ok(ok) => {
                db.update_account_sync_state(&account.id, &SyncState::ConnectedIdle)?;
                return Ok(ok);
            }
            Err(e) => {
                let st = classify_sync_error(&e);
                let _ = db.update_account_sync_state(&account.id, &st);
                return Err(e);
            }
        }
    }

    let mut session =
        match connect_imap_tls(&account.server, &account.email, account.auth_kind, &secret).await {
            Ok(s) => s,
            Err(e) => {
                let st = classify_sync_error(&e);
                let _ = db.update_account_sync_state(&account.id, &st);
                return Err(e);
            }
        };

    let result = async {
        let mailbox = examine_inbox(&mut session).await?;
        fetch_inbox_delta(&mut session, &mailbox, account, db).await
    }
    .await;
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
    ManualSyncCompleted {
        account_id: String,
        request_id: usize,
        success: bool,
    },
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

#[derive(Clone, Copy)]
enum WakeRequest {
    Check,
    Manual(usize),
}

async fn wait_for_wake(wake_rx: &mut broadcast::Receiver<WakeRequest>) -> WakeRequest {
    loop {
        match wake_rx.recv().await {
            Ok(request) => return request,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => std::future::pending::<()>().await,
        }
    }
}

fn is_mail_activity(response: &Response<'_>) -> bool {
    matches!(
        response,
        Response::MailboxData(MailboxDatum::Exists(_) | MailboxDatum::Recent(_))
    )
}

async fn wait_for_mail<T>(
    session: &mut async_imap::Session<T>,
    supports_idle: &mut bool,
    poll_interval: Duration,
    wake_rx: &mut broadcast::Receiver<WakeRequest>,
) -> Result<Option<WakeRequest>>
where
    T: AsyncRead + AsyncWrite + Unpin + std::fmt::Debug + Send,
{
    if !*supports_idle {
        let woken = tokio::select! {
            wake = wait_for_wake(wake_rx) => Some(wake),
            _ = tokio::time::sleep(poll_interval) => None,
        };
        return Ok(woken);
    }

    let (tag, started, activity) = tokio::time::timeout(Duration::from_secs(10), async {
        let tag = session.run_command("IDLE").await?;
        let mut activity = false;
        while let Some(response) = session.read_response().await? {
            match response.parsed() {
                Response::Continue { .. } => return Ok((tag, true, activity)),
                Response::Done {
                    tag: response_tag, ..
                } if response_tag == &tag => {
                    return Ok((tag, false, activity));
                }
                Response::Data {
                    status: Status::Bye,
                    ..
                } => break,
                response => activity |= is_mail_activity(response),
            }
        }
        bail!("IMAP connection closed while entering IDLE");
    })
    .await
    .context("IMAP IDLE timed out")??;

    if !started {
        *supports_idle = false;
        if !activity {
            let woken = tokio::select! {
                wake = wait_for_wake(wake_rx) => Some(wake),
                _ = tokio::time::sleep(poll_interval) => None,
            };
            return Ok(woken);
        }
        return Ok(None);
    }

    let mut woken = None;
    if !activity {
        // Keep the polling deadline even if the server sends keepalives,
        // and cleanly break out to send DONE on manual sync so the TLS session is reused.
        let wait_idle = tokio::time::timeout(poll_interval, async {
            while let Some(response) = session.read_response().await? {
                match response.parsed() {
                    Response::Data {
                        status: Status::Bye,
                        ..
                    } => break,
                    Response::Done {
                        tag: response_tag, ..
                    } if response_tag == &tag => break,
                    response if is_mail_activity(response) => return Ok(()),
                    _ => {}
                }
            }
            bail!("IMAP connection closed during IDLE");
        });
        tokio::select! {
            wake = wait_for_wake(wake_rx) => {
                woken = Some(wake);
            }
            wait = wait_idle => {
                if let Ok(result) = wait {
                    result?;
                }
            }
        }
    }

    tokio::time::timeout(Duration::from_secs(10), async {
        session.run_command_untagged("DONE").await?;
        while let Some(response) = session.read_response().await? {
            match response.parsed() {
                Response::Done {
                    tag: response_tag,
                    status: Status::Ok,
                    ..
                } if response_tag == &tag => return Ok(woken),
                Response::Done {
                    tag: response_tag, ..
                } if response_tag == &tag => break,
                Response::Data {
                    status: Status::Bye,
                    ..
                } => break,
                _ => {}
            }
        }
        bail!("IMAP server did not complete IDLE");
    })
    .await
    .context("IMAP IDLE DONE timed out")?
}

/// Manages isolated per-account real-time IMAP IDLE + fast-poll sync actors with graceful shutdown.
pub struct SyncManager {
    event_tx: broadcast::Sender<SyncEvent>,
    wake_tx: broadcast::Sender<WakeRequest>,
    poll_interval_secs: Arc<AtomicU64>,
    actors: Mutex<HashMap<String, watch::Sender<bool>>>,
}

impl SyncManager {
    pub fn new() -> Self {
        Self::with_poll_interval(30)
    }

    pub fn with_poll_interval(poll_interval_secs: u64) -> Self {
        let (event_tx, _) = broadcast::channel(128);
        let (wake_tx, _) = broadcast::channel(32);
        Self {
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
        self.trigger_sync_now();
    }

    pub fn trigger_sync_now(&self) {
        let _ = self.wake_tx.send(WakeRequest::Check);
    }

    pub fn request_manual_sync(&self, request_id: usize) {
        let _ = self.wake_tx.send(WakeRequest::Manual(request_id));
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

        let mut wake_rx = self.wake_tx.subscribe();
        let event_tx = self.event_tx.clone();
        let poll_interval = self.poll_interval_secs.clone();

        if account.provider == ProviderKind::Outlook && account.auth_kind == AuthKind::OAuth2XOAuth2 {
            rt.spawn(async move {
                let mut state = SyncState::Syncing;
                let mut pending_manual = None;
                let mut failures = 0u32;

                loop {
                    let attempt = tokio::select! {
                        biased;
                        _ = wait_for_stop(&mut stop_rx) => break,
                        result = async {
                            let secret = resolve_fresh_secret(&account, &creds).await?
                                .ok_or(AuthenticationRejected)?;
                            sync_outlook_graph_with_refresh(&account, &db, &creds, secret).await
                        } => result,
                    };

                    let next_state = match &attempt {
                        Ok(_) => {
                            failures = 0;
                            SyncState::ConnectedIdle
                        }
                        Err(err) => {
                            failures = failures.saturating_add(1);
                            warn!(account_id = %account.id, error = %err, "Outlook Graph INBOX check failed");
                            let classified = classify_sync_error(err);
                            if classified != SyncState::AuthExpired
                                && failures == 1
                                && state == SyncState::ConnectedIdle
                            {
                                SyncState::Syncing
                            } else {
                                classified
                            }
                        }
                    };
                    let changed = state != next_state;
                    state = next_state;
                    let _ = db.update_account_sync_state(&account.id, &state);
                    if changed || !matches!(&attempt, Ok((0, _))) {
                        let _ = event_tx.send(SyncEvent::AccountUpdated(account.id.clone()));
                    }
                    let success = attempt.is_ok();
                    if let Ok((_, notices)) = attempt {
                        if !notices.is_empty() {
                            let _ = event_tx.send(SyncEvent::NewMessages(notices));
                        }
                    }
                    if success || failures >= 2 || state == SyncState::AuthExpired {
                        if let Some(request_id) = pending_manual.take() {
                            let _ = event_tx.send(SyncEvent::ManualSyncCompleted {
                                account_id: account.id.clone(),
                                request_id,
                                success,
                            });
                        }
                    }

                    let wait_secs = if success {
                        poll_interval.load(Ordering::Relaxed)
                    } else if state == SyncState::AuthExpired {
                        60
                    } else {
                        (1u64 << failures.saturating_sub(1).min(6)).min(60)
                    };
                    tokio::select! {
                        biased;
                        _ = wait_for_stop(&mut stop_rx) => break,
                        wake = wait_for_wake(&mut wake_rx) => {
                            if let WakeRequest::Manual(request_id) = wake {
                                pending_manual = Some(request_id);
                                failures = 0;
                            }
                        }
                        _ = tokio::time::sleep(Duration::from_secs(wait_secs)) => {}
                    }
                }
                info!(account_id = %account.id, "Outlook Graph sync stopped");
            });
            return;
        }

        rt.spawn(async move {
            let mut connection = None;
            let mut state = SyncState::Syncing;
            let mut pending_manual = None;
            let mut failures = 0u32;
            let mut idle_failures = 0u32;

            loop {
                let attempt = tokio::select! {
                    biased;
                    _ = wait_for_stop(&mut stop_rx) => break,
                    result = async {
                        if connection.is_none() {
                            let secret = resolve_fresh_secret(&account, &creds).await?
                                .ok_or(AuthenticationRejected)?;
                            let mut session = connect_imap_tls(
                                &account.server, &account.email, account.auth_kind, &secret,
                            ).await?;
                            let supports_idle = if account.server.idle_enabled {
                                tokio::time::timeout(Duration::from_secs(10), session.capabilities())
                                    .await
                                    .context("IMAP CAPABILITY timed out")?
                                    .map_err(|_| anyhow::anyhow!("IMAP CAPABILITY failed"))?
                                    .has_str("IDLE")
                            } else {
                                false
                            };
                            let mailbox = examine_inbox(&mut session).await?;
                            connection = Some((session, mailbox, supports_idle));
                        }
                        let (session, mailbox, _) = connection.as_mut().expect("connected INBOX");
                        fetch_inbox_delta(session, mailbox, &account, &db).await
                    } => result,
                };

                let next_state = match &attempt {
                    Ok(_) => {
                        failures = 0;
                        SyncState::ConnectedIdle
                    }
                    Err(err) => {
                        connection = None;
                        failures = failures.saturating_add(1);
                        warn!(account_id = %account.id, error = %err, "INBOX check failed");
                        let classified = classify_sync_error(err);
                        if classified != SyncState::AuthExpired
                            && failures == 1
                            && state == SyncState::ConnectedIdle
                        {
                            // Absorb single transient proxy/TLS blip without flashing red dot
                            SyncState::Syncing
                        } else {
                            classified
                        }
                    }
                };
                let changed = state != next_state;
                state = next_state;
                let _ = db.update_account_sync_state(&account.id, &state);
                if changed || !matches!(&attempt, Ok((0, _))) {
                    let _ = event_tx.send(SyncEvent::AccountUpdated(account.id.clone()));
                }
                let success = attempt.is_ok();
                if let Ok((_, notices)) = attempt {
                    if !notices.is_empty() {
                        let _ = event_tx.send(SyncEvent::NewMessages(notices));
                    }
                }
                if success || failures >= 2 || state == SyncState::AuthExpired {
                    if let Some(request_id) = pending_manual.take() {
                        let _ = event_tx.send(SyncEvent::ManualSyncCompleted {
                            account_id: account.id.clone(),
                            request_id,
                            success,
                        });
                    }
                }

                let poll = Duration::from_secs(poll_interval.load(Ordering::Relaxed));
                if let Some((session, _, supports_idle)) = connection.as_mut() {
                    if idle_failures >= 2 {
                        tokio::select! {
                            biased;
                            _ = wait_for_stop(&mut stop_rx) => break,
                            wake = wait_for_wake(&mut wake_rx) => {
                                if let WakeRequest::Manual(request_id) = wake {
                                    pending_manual = Some(request_id);
                                    failures = 0;
                                    idle_failures = 0;
                                }
                            }
                            _ = tokio::time::sleep(poll) => {}
                        }
                    } else {
                        let idle_res = tokio::select! {
                            biased;
                            _ = wait_for_stop(&mut stop_rx) => break,
                            res = wait_for_mail(session, supports_idle, poll, &mut wake_rx) => res,
                        };
                        match idle_res {
                            Ok(woken) => {
                                idle_failures = 0;
                                if let Some(WakeRequest::Manual(request_id)) = woken {
                                    pending_manual = Some(request_id);
                                    failures = 0;
                                }
                            }
                            Err(_) => {
                                idle_failures = idle_failures.saturating_add(1);
                                let still_alive = tokio::time::timeout(
                                    Duration::from_secs(5),
                                    session.noop(),
                                )
                                .await
                                .map(|r| r.is_ok())
                                .unwrap_or(false);
                                if !still_alive {
                                    debug!(account_id = %account.id, "IMAP IDLE interrupted and NOOP failed; reconnecting");
                                    connection = None;
                                } else {
                                    debug!(account_id = %account.id, "IMAP IDLE interrupted but session survived NOOP");
                                }
                            }
                        }
                    }
                } else {
                    let secs = if state == SyncState::AuthExpired {
                        60
                    } else {
                        (1u64 << failures.saturating_sub(1).min(6)).min(60)
                    };
                    tokio::select! {
                        biased;
                        _ = wait_for_stop(&mut stop_rx) => break,
                        wake = wait_for_wake(&mut wake_rx) => {
                            if let WakeRequest::Manual(request_id) = wake {
                                pending_manual = Some(request_id);
                                failures = 0;
                                idle_failures = 0;
                            }
                        }
                        _ = tokio::time::sleep(Duration::from_secs(secs)) => {}
                    }
                }
            }
            info!(account_id = %account.id, "Account sync stopped");
        });
    }

    pub fn shutdown(&self) {
        self.stop_all_actors();
    }
}

impl Default for SyncManager {
    fn default() -> Self {
        Self::new()
    }
}

async fn sync_outlook_graph_with_refresh(
    account: &Account,
    db: &MailDatabase,
    creds: &CredentialStore,
    secret: StoredSecret,
) -> Result<(usize, Vec<NewMailNotice>)> {
    match microsoft_graph::sync_graph_inbox(account, &secret.secret, db).await {
        Ok(res) => Ok(res),
        Err(err) if err.is::<AuthenticationRejected>() => {
            if let Some(refreshed) = force_refresh_secret(account, creds, secret).await {
                microsoft_graph::sync_graph_inbox(account, &refreshed.secret, db).await
            } else {
                Err(err)
            }
        }
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex};

    async fn mock_command(server: &mut BufReader<DuplexStream>, expected: &str) -> String {
        let mut command = String::new();
        assert_ne!(server.read_line(&mut command).await.unwrap(), 0);
        let (tag, args) = command.trim_end().split_once(' ').unwrap();
        assert_eq!(args, expected);
        tag.to_string()
    }

    async fn mock_session() -> (async_imap::Session<DuplexStream>, BufReader<DuplexStream>) {
        let (client, server) = duplex(4096);
        let mut server = BufReader::new(server);
        let (session, ()) = tokio::join!(
            async {
                let mut client = async_imap::Client::new(client);
                read_imap_greeting(&mut client).await.unwrap();
                client.login("user", "code").await
            },
            async {
                server.write_all(b"* OK IMAP ready\r\n").await.unwrap();
                let tag = mock_command(&mut server, "LOGIN \"user\" \"code\"").await;
                server
                    .write_all(format!("{tag} OK Logged in\r\n").as_bytes())
                    .await
                    .unwrap();
            }
        );
        (session.unwrap(), server)
    }

    #[tokio::test]
    async fn icloud_uid_search_accepts_tagged_ok_without_search_data() {
        let (mut session, mut server) = mock_session().await;
        tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(
                async {
                    let uids = search_uids(&mut session, "UID 160:*", ProviderKind::ICloud)
                        .await
                        .unwrap();
                    assert!(uids.is_empty());
                    let uids = search_uids(&mut session, "UID 159:159", ProviderKind::ICloud)
                        .await
                        .unwrap();
                    assert_eq!(uids, BTreeSet::from([159]));
                    assert!(
                        search_uids(&mut session, "UID 160:*", ProviderKind::ICloud)
                            .await
                            .is_err()
                    );
                    assert!(
                        search_uids(&mut session, "UID 160:*", ProviderKind::QqMail)
                            .await
                            .is_err()
                    );
                },
                async {
                    for (command, data, status) in [
                        ("UID 160:*", "", "OK"),
                        ("UID 159:159", "* SEARCH 159\r\n", "OK"),
                        ("UID 160:*", "", "NO"),
                        ("UID 160:*", "", "OK"),
                    ] {
                        let tag = mock_command(&mut server, &format!("UID SEARCH {command}")).await;
                        server
                            .write_all(format!("{data}{tag} {status} SEARCH completed\r\n").as_bytes())
                            .await
                            .unwrap();
                    }
                },
            );
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn idle_wakes_and_downloads_new_uid_even_when_uidnext_is_stale() {
        let (mut session, mut server) = mock_session().await;
        let db = MailDatabase::open(":memory:").unwrap();
        let account = Account {
            id: "sync-test".into(),
            provider: ProviderKind::QqMail,
            email: "reader@example.com".into(),
            display_name: "Test inbox".into(),
            auth_kind: AuthKind::ImapAuthCode,
            server: ServerConfig::default(),
            sync_state: SyncState::Idle,
            enabled: true,
            notifications_enabled: true,
            credential_ref: "test".into(),
            unread_count: 0,
            last_sync_at: None,
        };
        db.upsert_account(&account).unwrap();
        let mut inbox = db.get_or_create_inbox(&account.id).unwrap();
        inbox.uid_validity = 99;
        inbox.last_uid = 40;
        db.upsert_mailbox(&inbox).unwrap();
        let mailbox = async_imap::types::Mailbox {
            exists: 1,
            uid_validity: Some(99),
            uid_next: Some(41),
            ..Default::default()
        };
        let mut supports_idle = true;
        let (_wake_tx, mut wake_rx) = broadcast::channel(4);
        tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(
                async {
                    wait_for_mail(&mut session, &mut supports_idle, Duration::from_secs(30), &mut wake_rx)
                        .await
                        .unwrap();
                    let (count, notices) = fetch_inbox_delta(&mut session, &mailbox, &account, &db).await.unwrap();
                    assert_eq!(count, 1);
                    assert_eq!(notices.len(), 1);
                    assert_eq!(db.get_or_create_inbox(&account.id).unwrap().last_uid, 41);
                    let detail = db.get_message_detail(&notices[0].msg_id).unwrap().unwrap();
                    assert_eq!(detail.summary.date_ts, 1795828500);
                    let (count, notices) = fetch_inbox_delta(&mut session, &mailbox, &account, &db).await.unwrap();
                    assert_eq!(count, 0);
                    assert!(notices.is_empty());
                },
                async {
                    let tag = mock_command(&mut server, "IDLE").await;
                    // QQ may send EXISTS before the continuation while entering IDLE.
                    server.write_all(b"* 2 EXISTS\r\n+ idling\r\n").await.unwrap();
                    let mut done = String::new();
                    server.read_line(&mut done).await.unwrap();
                    assert_eq!(done, "DONE\r\n");
                    server.write_all(format!("{tag} OK IDLE done\r\n").as_bytes()).await.unwrap();

                    let tag = mock_command(&mut server, "UID SEARCH UID 41:*").await;
                    server.write_all(format!("* SEARCH 41\r\n{tag} OK searched\r\n").as_bytes()).await.unwrap();
                    let tag = mock_command(&mut server, "UID FETCH 41 (UID FLAGS INTERNALDATE BODY.PEEK[])").await;
                    let body = "From: sender@example.com\r\nSubject: Delivered\r\n\r\nBody\r\n";
                    server.write_all(format!(
                        "* 2 FETCH (UID 41 FLAGS () INTERNALDATE \"28-Nov-2026 09:15:00 +0800\" BODY[] {{{}}}\r\n{body})\r\n{tag} OK fetched\r\n",
                        body.len()
                    ).as_bytes()).await.unwrap();

                    let tag = mock_command(&mut server, "UID SEARCH UID 42:*").await;
                    // A reversed n:* range can still return the latest existing UID.
                    server.write_all(format!("* SEARCH 41\r\n{tag} OK searched\r\n").as_bytes()).await.unwrap();
                }
            );
        }).await.expect("a push should bypass the polling interval");
    }

    #[tokio::test]
    async fn tagged_search_failure_is_not_an_empty_inbox() {
        let (mut session, mut server) = mock_session().await;
        tokio::join!(
            async {
                assert!(
                    search_uids(&mut session, "UID 41:*", ProviderKind::QqMail)
                        .await
                        .is_err()
                );
            },
            async {
                let tag = mock_command(&mut server, "UID SEARCH UID 41:*").await;
                server
                    .write_all(format!("{tag} NO temporary failure\r\n").as_bytes())
                    .await
                    .unwrap();
            }
        );
    }

    #[tokio::test]
    async fn netease_authenticates_and_identifies_before_opening_inbox_read_only() {
        let (stream, server) = duplex(4096);
        let mut server = BufReader::new(server);
        let email = "user@126.com";
        let secret = StoredSecret {
            username: email.into(),
            secret: "Aa7xK2mQp3bRw9Zn".into(),
            refresh_token: None,
            expires_at_ts: None,
            oauth_client_id: None,
            oauth_client_secret: None,
        };
        tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(
                async {
                    let mut session = authenticate_imap(
                        stream, "imap.126.com", email, AuthKind::ImapAuthCode, &secret,
                    ).await.unwrap();
                    let inbox = examine_inbox(&mut session).await.unwrap();
                    assert_eq!(inbox.exists, 2);
                    assert_eq!(inbox.uid_validity, Some(99));
                },
                async {
                    server.write_all(b"* OK Coremail ready\r\n").await.unwrap();
                    let tag = mock_command(&mut server, "LOGIN \"user@126.com\" \"Aa7xK2mQp3bRw9Zn\"").await;
                    server.write_all(format!("{tag} OK Logged in\r\n").as_bytes()).await.unwrap();
                    let id_command = format!(
                        "ID (\"name\" \"iMail\" \"version\" \"{}\" \"vendor\" \"iMail\")",
                        env!("CARGO_PKG_VERSION")
                    );
                    let tag = mock_command(&mut server, &id_command).await;
                    server.write_all(format!("* ID NIL\r\n{tag} OK ID completed\r\n").as_bytes()).await.unwrap();
                    let tag = mock_command(&mut server, "EXAMINE \"INBOX\"").await;
                    server.write_all(format!("* 2 EXISTS\r\n* OK [UIDVALIDITY 99] UID validity\r\n{tag} OK [READ-ONLY] Examine completed\r\n").as_bytes()).await.unwrap();
                }
            );
        }).await.unwrap();
    }

    #[tokio::test]
    async fn netease_policy_rejection_is_distinct_from_an_invalid_code() {
        let (mut session, mut server) = mock_session().await;
        tokio::join!(
            async {
                let error = examine_inbox(&mut session).await.unwrap_err();
                assert!(error.to_string().contains("Unsafe Login"));
                assert!(!error.is::<AuthenticationRejected>());
            },
            async {
                let tag = mock_command(&mut server, "EXAMINE \"INBOX\"").await;
                server.write_all(format!("{tag} NO Unsafe Login\r\n").as_bytes()).await.unwrap();
            }
        );
        let error = login_error(
            async_imap::error::Error::No("LOGIN failed".into()), "IMAP LOGIN", "imap.163.com",
        );
        assert!(error.is::<AuthenticationRejected>());
    }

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
        assert_eq!(
            format_uid_set(&[105, 101, 102, 103, 107, 102]),
            "101:103,105,107"
        );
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
        assert!(needs_imap_id("imaphz.qiye.163.com"));
        assert!(!needs_imap_id("imap.163.com.example.com"));
        assert!(!needs_imap_id("imap.qq.com"));
        assert!(!needs_imap_id("imap.gmail.com"));
    }
}
