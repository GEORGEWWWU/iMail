use anyhow::{Context, Result, bail};
use domain::*;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use storage::MailDatabase;
use tokio::io::AsyncWriteExt;
use tracing::warn;

use crate::oauth::{connect_tls_with_retry, decode_chunked_bytes, read_http_response_tolerant};
use crate::{AuthenticationRejected, INITIAL_SYNC_LIMIT, NewMailNotice, cache_sender_avatar};

const GRAPH_HOST: &str = "graph.microsoft.com";
const GRAPH_PORT: u16 = 443;

#[derive(Debug, Deserialize)]
struct GraphErrorEnvelope {
    error: Option<GraphErrorBody>,
}

#[derive(Debug, Deserialize)]
struct GraphErrorBody {
    code: Option<String>,
    message: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphUserProfile {
    mail: Option<String>,
    user_principal_name: Option<String>,
    display_name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphInboxFolder {
    total_item_count: Option<u64>,
    unread_item_count: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct GraphMessagesResponse {
    #[serde(default)]
    value: Vec<GraphMessageItem>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphMessageItem {
    id: String,
    received_date_time: Option<String>,
    #[serde(default)]
    is_read: bool,
    flag: Option<GraphFlag>,
    internet_message_id: Option<String>,
    subject: Option<String>,
    body_preview: Option<String>,
    #[serde(default)]
    has_attachments: bool,
    from: Option<GraphRecipient>,
    #[serde(default)]
    to_recipients: Vec<GraphRecipient>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphFlag {
    flag_status: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphRecipient {
    email_address: Option<GraphEmailAddress>,
}

#[derive(Debug, Deserialize)]
struct GraphEmailAddress {
    name: Option<String>,
    address: Option<String>,
}

/// Maps a Microsoft Graph immutable message ID to a deterministic non-zero `u32` UID
/// so Graph messages fit seamlessly into the existing SQLite `(account, mailbox, uid_validity, uid)` schema.
pub fn graph_message_uid(graph_id: &str) -> u32 {
    let hash = Sha256::digest(graph_id.as_bytes());
    let raw = u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]]);
    raw | 1
}

/// Encodes a Graph message ID for safe placement in a single URL path segment.
fn encode_path_segment(id: &str) -> String {
    let mut out = String::with_capacity(id.len() + 16);
    for b in id.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                use std::fmt::Write;
                let _ = write!(&mut out, "%{b:02X}");
            }
        }
    }
    out
}

async fn graph_get(path_and_query: &str, access_token: &str) -> Result<(u16, Vec<u8>)> {
    let mut tls = connect_tls_with_retry(GRAPH_HOST, GRAPH_PORT).await?;
    let req = format!(
        "GET {path_and_query} HTTP/1.1\r\n\
         Host: {GRAPH_HOST}\r\n\
         Authorization: Bearer {access_token}\r\n\
         Accept: */*\r\n\
         User-Agent: iMail/{version}\r\n\
         Connection: close\r\n\r\n",
        version = env!("CARGO_PKG_VERSION")
    );
    tls.write_all(req.as_bytes()).await?;
    tls.flush().await?;

    let raw = read_http_response_tolerant(&mut tls).await?;
    let Some(split_pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        bail!("Microsoft Graph 返回了无效的 HTTP 响应");
    };
    let headers = String::from_utf8_lossy(&raw[..split_pos]);
    let status = headers
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);

    let body_bytes = &raw[split_pos + 4..];
    let decoded = if headers.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        decode_chunked_bytes(body_bytes)
    } else {
        body_bytes.to_vec()
    };

    if status == 401 {
        return Err(AuthenticationRejected.into());
    }
    Ok((status, decoded))
}

fn format_graph_error(status: u16, body: &[u8]) -> String {
    if let Ok(env) = serde_json::from_slice::<GraphErrorEnvelope>(body) {
        if let Some(err) = env.error {
            let code = err.code.unwrap_or_else(|| format!("HTTP {status}"));
            let msg = err.message.unwrap_or_default();
            if !msg.is_empty() {
                return format!("{code}: {msg}");
            }
            return code;
        }
    }
    let snippet = String::from_utf8_lossy(body);
    let trimmed = snippet.trim();
    if trimmed.is_empty() {
        format!("HTTP {status}")
    } else {
        format!("HTTP {status}: {}", &trimmed[..trimmed.len().min(180)])
    }
}

/// Fetches the signed-in Microsoft user's email address & display name from `/v1.0/me`.
pub async fn fetch_profile_email(access_token: &str) -> Result<(Option<String>, Option<String>)> {
    let (status, body) = graph_get("/v1.0/me?$select=mail,userPrincipalName,displayName", access_token).await?;
    if status != 200 {
        bail!("读取微软账户信息失败: {}", format_graph_error(status, &body));
    }
    let profile: GraphUserProfile =
        serde_json::from_slice(&body).context("无法解析 Microsoft Graph 用户资料")?;
    let email = profile
        .mail
        .as_deref()
        .map(str::trim)
        .filter(|s| s.contains('@') && !s.is_empty())
        .or_else(|| {
            profile
                .user_principal_name
                .as_deref()
                .map(str::trim)
                .filter(|s| s.contains('@') && !s.is_empty())
        })
        .map(ToString::to_string);
    let name = profile
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    Ok((email, name))
}

/// Verifies live Microsoft Graph inbox access (works for both personal Outlook.com and M365 accounts
/// without requiring the legacy Outlook Web IMAP toggle).
pub async fn test_graph_connection(access_token: &str) -> Result<String> {
    let (status, body) = graph_get(
        "/v1.0/me/mailFolders/inbox?$select=id,displayName,totalItemCount,unreadItemCount",
        access_token,
    )
    .await?;
    if status != 200 {
        bail!("Microsoft Graph 邮箱验证失败: {}", format_graph_error(status, &body));
    }
    let folder: GraphInboxFolder =
        serde_json::from_slice(&body).context("无法解析收件箱元数据")?;
    Ok(format!(
        "Microsoft Graph 连接成功 · 收件箱共 {} 封邮件（未读 {} 封）",
        folder.total_item_count.unwrap_or(0),
        folder.unread_item_count.unwrap_or(0)
    ))
}

/// Incrementally syncs the newest inbox messages from Microsoft Graph into SQLite,
/// fetching full RFC 822 MIME (`/$value`) only for messages not yet cached locally.
pub async fn sync_graph_inbox(
    account: &Account,
    access_token: &str,
    db: &MailDatabase,
) -> Result<(usize, Vec<NewMailNotice>)> {
    let mut mb = db.get_or_create_inbox(&account.id)?;
    let had_prior_sync = mb.last_uid > 0;
    let existing_uids = db.existing_uids_for_mailbox(&mb.id)?;

    let list_path = format!(
        "/v1.0/me/mailFolders/inbox/messages?$top={INITIAL_SYNC_LIMIT}&$orderby=receivedDateTime%20desc&$select=id,receivedDateTime,isRead,flag,internetMessageId,subject,bodyPreview,hasAttachments,from,toRecipients"
    );
    let (status, body) = graph_get(&list_path, access_token).await?;
    if status != 200 {
        bail!("拉取 Outlook 收件箱列表失败: {}", format_graph_error(status, &body));
    }

    let list: GraphMessagesResponse =
        serde_json::from_slice(&body).context("无法解析 Outlook 邮件列表")?;

    let mut synced = 0usize;
    let mut new_notices = Vec::new();

    // Process oldest-to-newest among the fetched batch so notifications arrive in natural order.
    for msg in list.value.into_iter().rev() {
        let uid = graph_message_uid(&msg.id);
        if existing_uids.contains(&uid) {
            continue;
        }

        let internal_id = format!("{}-{}-{}", account.id, mb.uid_validity, uid);
        let graph_ts = msg
            .received_date_time
            .as_deref()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.timestamp())
            .filter(|&ts| ts > 0);
        let is_starred = msg
            .flag
            .as_ref()
            .and_then(|f| f.flag_status.as_deref())
            .map(|s| s.eq_ignore_ascii_case("flagged"))
            .unwrap_or(false);

        let mime_path = format!("/v1.0/me/messages/{}/$value", encode_path_segment(&msg.id));
        let mime_parsed = match graph_get(&mime_path, access_token).await {
            Ok((200, raw_mime)) if !raw_mime.is_empty() => {
                match mime_reader::parse_raw_mime(&raw_mime, &internal_id) {
                    Ok(p) => Some(p),
                    Err(e) => {
                        warn!(account_id = %account.id, error = %e, "Graph MIME parse failed; using metadata fallback");
                        None
                    }
                }
            }
            Ok((st, _)) => {
                warn!(account_id = %account.id, status = st, "Graph $value non-200; using metadata fallback");
                None
            }
            Err(e) if e.is::<AuthenticationRejected>() => return Err(e),
            Err(e) => {
                warn!(account_id = %account.id, error = %e, "Graph $value fetch failed; using metadata fallback");
                None
            }
        };

        let (detail, avatar_path) = if let Some(parsed) = mime_parsed {
            let avatar_path =
                cache_sender_avatar(db, &parsed.from_addr, parsed.sender_avatar_bytes);
            let mut attachments = parsed.attachments;
            crate::cache_parsed_attachments(db, &mut attachments, parsed.attachment_blobs);
            let date_ts = graph_ts
                .or_else(|| (parsed.date_ts > 0).then_some(parsed.date_ts))
                .unwrap_or(0);
            let has_attachments = !attachments.is_empty() || msg.has_attachments;
            let detail = MessageDetail {
                summary: MessageSummary {
                    id: internal_id.clone(),
                    account_id: account.id.clone(),
                    account_provider: account.provider,
                    account_email: account.email.clone(),
                    mailbox_id: mb.id.clone(),
                    uid_validity: mb.uid_validity,
                    uid,
                    message_id_header: if parsed.message_id.is_empty() {
                        msg.internet_message_id.clone().unwrap_or_default()
                    } else {
                        parsed.message_id
                    },
                    from_name: parsed.from_name,
                    from_addr: parsed.from_addr,
                    to_addr: parsed.to_addr,
                    subject: parsed.subject,
                    snippet: parsed.snippet,
                    date_ts,
                    is_read: msg.is_read,
                    is_starred,
                    is_archived: false,
                    has_attachments,
                    body_cached: true,
                },
                body_text: parsed.body_text,
                body_html: parsed.body_html,
                attachments,
            };
            (detail, avatar_path)
        } else {
            let from_addr = msg
                .from
                .as_ref()
                .and_then(|r| r.email_address.as_ref())
                .and_then(|e| e.address.clone())
                .unwrap_or_default();
            let from_name = msg
                .from
                .as_ref()
                .and_then(|r| r.email_address.as_ref())
                .and_then(|e| e.name.clone())
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| from_addr.clone());
            let to_addr = msg
                .to_recipients
                .iter()
                .filter_map(|r| r.email_address.as_ref().and_then(|e| e.address.clone()))
                .collect::<Vec<_>>()
                .join(", ");
            let subject = msg
                .subject
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "(无主题)".to_string());
            let snippet = msg.body_preview.clone().unwrap_or_default();
            let avatar_path = cache_sender_avatar(db, &from_addr, None);
            let detail = MessageDetail {
                summary: MessageSummary {
                    id: internal_id.clone(),
                    account_id: account.id.clone(),
                    account_provider: account.provider,
                    account_email: account.email.clone(),
                    mailbox_id: mb.id.clone(),
                    uid_validity: mb.uid_validity,
                    uid,
                    message_id_header: msg.internet_message_id.unwrap_or_default(),
                    from_name,
                    from_addr,
                    to_addr,
                    subject,
                    snippet: snippet.clone(),
                    date_ts: graph_ts.unwrap_or(0),
                    is_read: msg.is_read,
                    is_starred,
                    is_archived: false,
                    has_attachments: msg.has_attachments,
                    body_cached: true,
                },
                body_text: snippet,
                body_html: None,
                attachments: Vec::new(),
            };
            (detail, avatar_path)
        };

        let was_newly_inserted = db.upsert_message(&detail)?;
        if was_newly_inserted && !detail.summary.is_read && had_prior_sync && account.notifications_enabled {
            new_notices.push(NewMailNotice {
                msg_id: detail.summary.id,
                provider: account.provider,
                account_email: account.email.clone(),
                from_name: detail.summary.from_name,
                from_addr: detail.summary.from_addr,
                subject: detail.summary.subject,
                snippet: detail.summary.snippet,
                avatar_path,
            });
        }
        synced += 1;
    }

    if mb.last_uid == 0 {
        mb.last_uid = 1;
        db.upsert_mailbox(&mb)?;
    }

    Ok((synced, new_notices))
}

pub(crate) async fn fetch_raw_mime_by_internet_id(
    access_token: &str,
    internet_message_id: &str,
) -> Result<Vec<u8>> {
    let escaped = internet_message_id.replace('\'', "''");
    let query_val: String = url::form_urlencoded::byte_serialize(
        format!("internetMessageId eq '{escaped}'").as_bytes(),
    )
    .collect();
    let list_path = format!("/v1.0/me/messages?$top=1&$select=id&$filter={query_val}");
    let (status, body) = graph_get(&list_path, access_token).await?;
    if status != 200 {
        bail!("查询 Outlook 邮件失败: {}", format_graph_error(status, &body));
    }
    #[derive(Deserialize)]
    struct IdItem {
        id: String,
    }
    #[derive(Deserialize)]
    struct IdList {
        value: Vec<IdItem>,
    }
    let list: IdList = serde_json::from_slice(&body).context("无法解析 Outlook 邮件 ID")?;
    let first = list.value.first().context("服务器上未找到该邮件")?;
    let mime_path = format!("/v1.0/me/messages/{}/$value", encode_path_segment(&first.id));
    let (status, raw) = graph_get(&mime_path, access_token).await?;
    if status != 200 || raw.is_empty() {
        bail!("下载 Outlook 邮件原文失败 (HTTP {status})");
    }
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_uid_is_stable_and_nonzero() {
        let a = graph_message_uid("AAMkAGI2THVSAAA=");
        let b = graph_message_uid("AAMkAGI2THVSAAA=");
        let c = graph_message_uid("AAMkAGI2THVSAAB=");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, 0);
    }

    #[test]
    fn encodes_graph_id_path_segment_safely() {
        assert_eq!(encode_path_segment("AA+B/C=D-1_2"), "AA%2BB%2FC%3DD-1_2");
    }
}
