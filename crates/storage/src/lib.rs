use anyhow::{Context, Result};
use chrono::{NaiveDate, TimeZone, Utc};
use domain::*;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct DailyMailCount {
    pub total: usize,
    pub by_account: HashMap<String, usize>,
}

/// Thread-safe SQLite + FTS5 local cache repository.
/// Always stored inside the portable non-C: `data/` directory.
#[derive(Clone)]
pub struct MailDatabase {
    conn: Arc<Mutex<Connection>>,
    db_path: PathBuf,
}

impl MailDatabase {
    pub fn open(db_path: impl AsRef<Path>) -> Result<Self> {
        let path = db_path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&path)
            .with_context(|| format!("failed to open SQLite database at {}", path.display()))?;

        // WAL mode, foreign keys, bounded page cache (~8 MB), busy timeout
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;
            PRAGMA cache_size = -8192;
            PRAGMA temp_store = FILE;
            ",
        )?;

        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
            db_path: path,
        };
        db.run_migrations()?;
        Ok(db)
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn db_size_bytes(&self) -> u64 {
        std::fs::metadata(&self.db_path).map(|m| m.len()).unwrap_or(0)
    }

    fn run_migrations(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS schema_migrations (
                version INTEGER PRIMARY KEY,
                applied_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS accounts (
                id TEXT PRIMARY KEY,
                provider TEXT NOT NULL,
                email TEXT NOT NULL UNIQUE,
                display_name TEXT NOT NULL,
                auth_kind TEXT NOT NULL,
                server_json TEXT NOT NULL,
                sync_state TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                notifications_enabled INTEGER NOT NULL DEFAULT 1,
                credential_ref TEXT NOT NULL,
                last_sync_at INTEGER
            );

            CREATE TABLE IF NOT EXISTS mailboxes (
                id TEXT PRIMARY KEY,
                account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
                remote_name TEXT NOT NULL,
                display_name TEXT NOT NULL,
                special_use TEXT NOT NULL,
                uid_validity INTEGER NOT NULL DEFAULT 0,
                last_uid INTEGER NOT NULL DEFAULT 0,
                UNIQUE(account_id, remote_name)
            );

            CREATE TABLE IF NOT EXISTS messages (
                id TEXT PRIMARY KEY,
                account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
                mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
                uid_validity INTEGER NOT NULL,
                uid INTEGER NOT NULL,
                message_id_header TEXT NOT NULL DEFAULT '',
                from_name TEXT NOT NULL,
                from_addr TEXT NOT NULL,
                to_addr TEXT NOT NULL,
                subject TEXT NOT NULL,
                snippet TEXT NOT NULL,
                date_ts INTEGER NOT NULL,
                is_read INTEGER NOT NULL DEFAULT 0,
                is_starred INTEGER NOT NULL DEFAULT 0,
                is_archived INTEGER NOT NULL DEFAULT 0,
                has_attachments INTEGER NOT NULL DEFAULT 0,
                body_text TEXT,
                body_html TEXT,
                UNIQUE(account_id, mailbox_id, uid_validity, uid)
            );

            CREATE INDEX IF NOT EXISTS idx_messages_date ON messages(date_ts DESC);
            CREATE INDEX IF NOT EXISTS idx_messages_account_date ON messages(account_id, date_ts DESC);
            CREATE INDEX IF NOT EXISTS idx_messages_unread ON messages(is_read, is_archived, date_ts DESC);
            CREATE INDEX IF NOT EXISTS idx_messages_starred ON messages(is_starred, date_ts DESC);

            CREATE TABLE IF NOT EXISTS attachments (
                id TEXT PRIMARY KEY,
                message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
                filename TEXT NOT NULL,
                mime_type TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                downloaded_path TEXT
            );

            CREATE INDEX IF NOT EXISTS idx_attachments_msg ON attachments(message_id);

            CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
                msg_id UNINDEXED,
                from_name,
                from_addr,
                subject,
                snippet,
                body_text,
                tokenize = 'unicode61'
            );

            CREATE TRIGGER IF NOT EXISTS messages_ai AFTER INSERT ON messages BEGIN
                INSERT INTO messages_fts(msg_id, from_name, from_addr, subject, snippet, body_text)
                VALUES (new.id, new.from_name, new.from_addr, new.subject, new.snippet, COALESCE(new.body_text, ''));
            END;

            CREATE TRIGGER IF NOT EXISTS messages_ad AFTER DELETE ON messages BEGIN
                DELETE FROM messages_fts WHERE msg_id = old.id;
            END;

            CREATE TRIGGER IF NOT EXISTS messages_au AFTER UPDATE OF subject, snippet, body_text ON messages BEGIN
                DELETE FROM messages_fts WHERE msg_id = old.id;
                INSERT INTO messages_fts(msg_id, from_name, from_addr, subject, snippet, body_text)
                VALUES (new.id, new.from_name, new.from_addr, new.subject, new.snippet, COALESCE(new.body_text, ''));
            END;

            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value_json TEXT NOT NULL
            );
            ",
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at) VALUES (1, ?1)",
            params![Utc::now().timestamp()],
        )?;
        Ok(())
    }

    pub fn load_settings(&self) -> Result<AppSettings> {
        let conn = self.conn.lock().unwrap();
        let val: Option<String> = conn
            .query_row(
                "SELECT value_json FROM settings WHERE key = 'app_settings'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        match val {
            Some(s) => Ok(serde_json::from_str(&s).unwrap_or_default()),
            None => Ok(AppSettings::default()),
        }
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let json = serde_json::to_string(settings)?;
        conn.execute(
            "INSERT INTO settings(key, value_json) VALUES ('app_settings', ?1)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
            params![json],
        )?;
        Ok(())
    }

    pub fn upsert_account(&self, account: &Account) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let server_json = serde_json::to_string(&account.server)?;
        let last_sync = account.last_sync_at.map(|dt| dt.timestamp());
        conn.execute(
            "INSERT INTO accounts (
                id, provider, email, display_name, auth_kind, server_json,
                sync_state, enabled, notifications_enabled, credential_ref, last_sync_at
            ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
            ON CONFLICT(id) DO UPDATE SET
                display_name = excluded.display_name,
                auth_kind = excluded.auth_kind,
                server_json = excluded.server_json,
                sync_state = excluded.sync_state,
                enabled = excluded.enabled,
                notifications_enabled = excluded.notifications_enabled,
                credential_ref = excluded.credential_ref,
                last_sync_at = excluded.last_sync_at",
            params![
                account.id,
                account.provider.as_str(),
                account.email,
                account.display_name,
                account.auth_kind.as_str(),
                server_json,
                account.sync_state.as_str(),
                account.enabled as i32,
                account.notifications_enabled as i32,
                account.credential_ref,
                last_sync,
            ],
        )?;
        Ok(())
    }

    pub fn update_account_sync_state(&self, account_id: &str, state: &SyncState) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let now = Utc::now().timestamp();
        conn.execute(
            "UPDATE accounts SET sync_state = ?1, last_sync_at = ?2 WHERE id = ?3",
            params![state.as_str(), now, account_id],
        )?;
        Ok(())
    }

    pub fn set_account_enabled(&self, account_id: &str, enabled: bool) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let state = if enabled { SyncState::Idle } else { SyncState::Disabled };
        conn.execute(
            "UPDATE accounts SET enabled = ?1, sync_state = ?2 WHERE id = ?3",
            params![enabled as i32, state.as_str(), account_id],
        )?;
        Ok(())
    }

    pub fn set_account_notifications(&self, account_id: &str, enabled: bool) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE accounts SET notifications_enabled = ?1 WHERE id = ?2",
            params![enabled as i32, account_id],
        )?;
        Ok(())
    }

    pub fn delete_account(&self, account_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM accounts WHERE id = ?1", params![account_id])?;
        Ok(())
    }

    pub fn list_accounts(&self) -> Result<Vec<Account>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT a.id, a.provider, a.email, a.display_name, a.auth_kind, a.server_json,
                    a.sync_state, a.enabled, a.notifications_enabled, a.credential_ref, a.last_sync_at,
                    (SELECT COUNT(*) FROM messages m WHERE m.account_id = a.id AND m.is_read = 0 AND m.is_archived = 0) AS unread_count
             FROM accounts a
             ORDER BY a.email ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let server_str: String = row.get(5)?;
            let server: ServerConfig = serde_json::from_str(&server_str).unwrap_or_default();
            let email: String = row.get(2)?;
            let last_sync_ts: Option<i64> = row.get(10)?;
            Ok(Account {
                id: row.get(0)?,
                provider: ProviderKind::from_str_lossy(&row.get::<_, String>(1)?)
                    .for_imap_account(&email, &server.imap_host),
                email,
                display_name: row.get(3)?,
                auth_kind: AuthKind::from_str_lossy(&row.get::<_, String>(4)?),
                server,
                sync_state: SyncState::from_str_lossy(&row.get::<_, String>(6)?),
                enabled: row.get::<_, i32>(7)? != 0,
                notifications_enabled: row.get::<_, i32>(8)? != 0,
                credential_ref: row.get(9)?,
                unread_count: row.get::<_, i64>(11)? as u64,
                last_sync_at: last_sync_ts.and_then(|ts| Utc.timestamp_opt(ts, 0).single()),
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn upsert_mailbox(&self, mailbox: &Mailbox) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO mailboxes(id, account_id, remote_name, display_name, special_use, uid_validity, last_uid)
             VALUES (?1,?2,?3,?4,?5,?6,?7)
             ON CONFLICT(account_id, remote_name) DO UPDATE SET
                display_name = excluded.display_name,
                special_use = excluded.special_use,
                uid_validity = excluded.uid_validity,
                last_uid = excluded.last_uid",
            params![
                mailbox.id,
                mailbox.account_id,
                mailbox.remote_name,
                mailbox.display_name,
                mailbox.special_use.as_str(),
                mailbox.uid_validity,
                mailbox.last_uid,
            ],
        )?;
        Ok(())
    }

    pub fn get_or_create_inbox(&self, account_id: &str) -> Result<Mailbox> {
        let conn = self.conn.lock().unwrap();
        let existing: Option<Mailbox> = conn
            .query_row(
                "SELECT id, account_id, remote_name, display_name, special_use, uid_validity, last_uid
                 FROM mailboxes WHERE account_id = ?1 AND remote_name = 'INBOX'",
                params![account_id],
                |row| {
                    Ok(Mailbox {
                        id: row.get(0)?,
                        account_id: row.get(1)?,
                        remote_name: row.get(2)?,
                        display_name: row.get(3)?,
                        special_use: SpecialUse::from_str_lossy(&row.get::<_, String>(4)?),
                        uid_validity: row.get(5)?,
                        last_uid: row.get(6)?,
                    })
                },
            )
            .optional()?;
        if let Some(mb) = existing {
            return Ok(mb);
        }
        let mb = Mailbox {
            id: uuid::Uuid::new_v4().to_string(),
            account_id: account_id.to_string(),
            remote_name: "INBOX".to_string(),
            display_name: "收件箱".to_string(),
            special_use: SpecialUse::Inbox,
            uid_validity: 1,
            last_uid: 0,
        };
        conn.execute(
            "INSERT INTO mailboxes(id, account_id, remote_name, display_name, special_use, uid_validity, last_uid)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                mb.id,
                mb.account_id,
                mb.remote_name,
                mb.display_name,
                mb.special_use.as_str(),
                mb.uid_validity,
                mb.last_uid,
            ],
        )?;
        Ok(mb)
    }

    pub fn reset_mailbox_for_uidvalidity(&self, mailbox_id: &str, new_uid_validity: u32) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM messages WHERE mailbox_id = ?1", params![mailbox_id])?;
        conn.execute(
            "UPDATE mailboxes SET uid_validity = ?1, last_uid = 0 WHERE id = ?2",
            params![new_uid_validity, mailbox_id],
        )?;
        Ok(())
    }

    /// Returns the set of locally cached UIDs for a mailbox (used by Microsoft Graph incremental sync).
    pub fn existing_uids_for_mailbox(&self, mailbox_id: &str) -> Result<std::collections::HashSet<u32>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT uid FROM messages WHERE mailbox_id = ?1")?;
        let rows = stmt.query_map(params![mailbox_id], |row| row.get::<_, u32>(0))?;
        let mut out = std::collections::HashSet::new();
        for r in rows {
            out.insert(r?);
        }
        Ok(out)
    }

    /// Inserts a newly fetched message, or updates body/snippet if already present.
    /// IMPORTANT: Never overwrites local `is_read`, `is_starred`, or `is_archived` on conflict,
    /// so local user read/unread actions are preserved across all future syncs!
    /// Returns `true` if this message was newly inserted (did not exist locally before).
    pub fn upsert_message(&self, detail: &MessageDetail) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let s = &detail.summary;
        let existed: bool = conn
            .query_row(
                "SELECT 1 FROM messages WHERE account_id = ?1 AND mailbox_id = ?2 AND uid_validity = ?3 AND uid = ?4",
                params![s.account_id, s.mailbox_id, s.uid_validity, s.uid],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);

        conn.execute(
            "INSERT INTO messages (
                id, account_id, mailbox_id, uid_validity, uid, message_id_header,
                from_name, from_addr, to_addr, subject, snippet, date_ts,
                is_read, is_starred, is_archived, has_attachments, body_text, body_html
            ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)
            ON CONFLICT(account_id, mailbox_id, uid_validity, uid) DO UPDATE SET
                snippet = CASE WHEN length(excluded.snippet) > 0 THEN excluded.snippet ELSE messages.snippet END,
                body_text = COALESCE(excluded.body_text, messages.body_text),
                body_html = COALESCE(excluded.body_html, messages.body_html)",
            params![
                s.id,
                s.account_id,
                s.mailbox_id,
                s.uid_validity,
                s.uid,
                s.message_id_header,
                s.from_name,
                s.from_addr,
                s.to_addr,
                s.subject,
                s.snippet,
                s.date_ts,
                s.is_read as i32,
                s.is_starred as i32,
                s.is_archived as i32,
                (!detail.attachments.is_empty() || s.has_attachments) as i32,
                if detail.body_text.is_empty() { None } else { Some(&detail.body_text) },
                detail.body_html.as_deref(),
            ],
        )?;

        for att in &detail.attachments {
            conn.execute(
                "INSERT INTO attachments(id, message_id, filename, mime_type, size_bytes, downloaded_path)
                 VALUES (?1,?2,?3,?4,?5,?6)
                 ON CONFLICT(id) DO UPDATE SET
                   downloaded_path = COALESCE(excluded.downloaded_path, attachments.downloaded_path)",
                params![
                    att.id,
                    s.id,
                    att.filename,
                    att.mime_type,
                    att.size_bytes as i64,
                    att.downloaded_path,
                ],
            )?;
        }
        Ok(!existed)
    }

    pub fn query_messages(&self, q: &MailQuery) -> Result<(Vec<MessageSummary>, usize)> {
        let conn = self.conn.lock().unwrap();
        let limit = if q.limit == 0 { 50 } else { q.limit.min(200) };

        let mut where_clauses = vec!["1=1".to_string()];
        let mut params_vec: Vec<rusqlite::types::Value> = Vec::new();

        if let Some(ref aid) = q.account_id {
            where_clauses.push("m.account_id = ?".to_string());
            params_vec.push(rusqlite::types::Value::Text(aid.clone()));
        }
        if q.unread_only {
            where_clauses.push("m.is_read = 0".to_string());
        }
        if q.starred_only {
            where_clauses.push("m.is_starred = 1".to_string());
        }
        if q.archived_only {
            where_clauses.push("m.is_archived = 1".to_string());
        } else if !q.include_archived {
            where_clauses.push("m.is_archived = 0".to_string());
        }
        if q.has_attachments_only {
            where_clauses.push("m.has_attachments = 1".to_string());
        }

        let mut join_fts = "";
        if let Some(ref search) = q.search_text {
            let trimmed = search.trim();
            if !trimmed.is_empty() {
                join_fts = "JOIN messages_fts fts ON fts.msg_id = m.id";
                let fts_query = build_fts_query(trimmed);
                where_clauses.push("messages_fts MATCH ?".to_string());
                params_vec.push(rusqlite::types::Value::Text(fts_query));
            }
        }

        let where_sql = where_clauses.join(" AND ");
        let count_sql = format!(
            "SELECT COUNT(*) FROM messages m {join_fts} WHERE {where_sql}"
        );
        let total: usize = {
            let mut stmt = conn.prepare(&count_sql)?;
            let count: i64 = stmt.query_row(rusqlite::params_from_iter(params_vec.iter()), |r| r.get(0))?;
            count as usize
        };

        let select_sql = format!(
            "SELECT m.id, m.account_id, a.provider, a.email, m.mailbox_id, m.uid_validity, m.uid,
                    m.message_id_header, m.from_name, m.from_addr, m.to_addr, m.subject, m.snippet,
                    m.date_ts, m.is_read, m.is_starred, m.is_archived, m.has_attachments,
                    (m.body_text IS NOT NULL) AS body_cached,
                    CASE WHEN json_valid(a.server_json) THEN CAST(json_extract(a.server_json, '$.imap_host') AS TEXT) END
             FROM messages m
             JOIN accounts a ON a.id = m.account_id
             {join_fts}
             WHERE {where_sql}
             ORDER BY m.date_ts DESC
             LIMIT ? OFFSET ?"
        );

        params_vec.push(rusqlite::types::Value::Integer(limit as i64));
        params_vec.push(rusqlite::types::Value::Integer(q.offset as i64));

        let mut stmt = conn.prepare(&select_sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params_vec.iter()), |row| {
            let email: String = row.get(3)?;
            let host: Option<String> = row.get(19)?;
            Ok(MessageSummary {
                id: row.get(0)?,
                account_id: row.get(1)?,
                account_provider: ProviderKind::from_str_lossy(&row.get::<_, String>(2)?)
                    .for_imap_account(&email, host.as_deref().unwrap_or_default()),
                account_email: email,
                mailbox_id: row.get(4)?,
                uid_validity: row.get(5)?,
                uid: row.get(6)?,
                message_id_header: row.get(7)?,
                from_name: row.get(8)?,
                from_addr: row.get(9)?,
                to_addr: row.get(10)?,
                subject: row.get(11)?,
                snippet: row.get(12)?,
                date_ts: row.get(13)?,
                is_read: row.get::<_, i32>(14)? != 0,
                is_starred: row.get::<_, i32>(15)? != 0,
                is_archived: row.get::<_, i32>(16)? != 0,
                has_attachments: row.get::<_, i32>(17)? != 0,
                body_cached: row.get::<_, i32>(18)? != 0,
            })
        })?;

        let mut items = Vec::with_capacity(limit);
        for r in rows {
            items.push(r?);
        }
        Ok((items, total))
    }

    pub fn get_message_detail(&self, msg_id: &str) -> Result<Option<MessageDetail>> {
        let conn = self.conn.lock().unwrap();
        let row_opt = conn
            .query_row(
                "SELECT m.id, m.account_id, a.provider, a.email, m.mailbox_id, m.uid_validity, m.uid,
                        m.message_id_header, m.from_name, m.from_addr, m.to_addr, m.subject, m.snippet,
                        m.date_ts, m.is_read, m.is_starred, m.is_archived, m.has_attachments,
                        COALESCE(m.body_text, ''), m.body_html,
                        CASE WHEN json_valid(a.server_json) THEN CAST(json_extract(a.server_json, '$.imap_host') AS TEXT) END
                 FROM messages m
                 JOIN accounts a ON a.id = m.account_id
                 WHERE m.id = ?1",
                params![msg_id],
                |row| {
                    let body_text: String = row.get(18)?;
                    let body_html: Option<String> = row.get(19)?;
                    let email: String = row.get(3)?;
                    let host: Option<String> = row.get(20)?;
                    Ok((
                        MessageSummary {
                            id: row.get(0)?,
                            account_id: row.get(1)?,
                            account_provider: ProviderKind::from_str_lossy(&row.get::<_, String>(2)?)
                                .for_imap_account(&email, host.as_deref().unwrap_or_default()),
                            account_email: email,
                            mailbox_id: row.get(4)?,
                            uid_validity: row.get(5)?,
                            uid: row.get(6)?,
                            message_id_header: row.get(7)?,
                            from_name: row.get(8)?,
                            from_addr: row.get(9)?,
                            to_addr: row.get(10)?,
                            subject: row.get(11)?,
                            snippet: row.get(12)?,
                            date_ts: row.get(13)?,
                            is_read: row.get::<_, i32>(14)? != 0,
                            is_starred: row.get::<_, i32>(15)? != 0,
                            is_archived: row.get::<_, i32>(16)? != 0,
                            has_attachments: row.get::<_, i32>(17)? != 0,
                            body_cached: !body_text.is_empty() || body_html.is_some(),
                        },
                        body_text,
                        body_html,
                    ))
                },
            )
            .optional()?;

        let Some((summary, body_text, body_html)) = row_opt else {
            return Ok(None);
        };

        let mut stmt = conn.prepare(
            "SELECT id, message_id, filename, mime_type, size_bytes, downloaded_path
             FROM attachments WHERE message_id = ?1",
        )?;
        let attachments = stmt
            .query_map(params![msg_id], |r| {
                Ok(Attachment {
                    id: r.get(0)?,
                    message_id: r.get(1)?,
                    filename: r.get(2)?,
                    mime_type: r.get(3)?,
                    size_bytes: r.get::<_, i64>(4)? as u64,
                    downloaded_path: r.get(5)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        Ok(Some(MessageDetail {
            summary,
            body_text,
            body_html,
            attachments,
        }))
    }

    pub fn get_attachment(&self, attachment_id: &str) -> Result<Option<Attachment>> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT id, message_id, filename, mime_type, size_bytes, downloaded_path
                 FROM attachments WHERE id = ?1",
                params![attachment_id],
                |r| {
                    Ok(Attachment {
                        id: r.get(0)?,
                        message_id: r.get(1)?,
                        filename: r.get(2)?,
                        mime_type: r.get(3)?,
                        size_bytes: r.get::<_, i64>(4)? as u64,
                        downloaded_path: r.get(5)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn update_attachment_path(&self, attachment_id: &str, path: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE attachments SET downloaded_path = ?1 WHERE id = ?2",
            params![path, attachment_id],
        )?;
        Ok(())
    }

    pub fn set_read(&self, msg_id: &str, is_read: bool) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE messages SET is_read = ?1 WHERE id = ?2",
            params![is_read as i32, msg_id],
        )?;
        Ok(())
    }

    pub fn set_starred(&self, msg_id: &str, is_starred: bool) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE messages SET is_starred = ?1 WHERE id = ?2",
            params![is_starred as i32, msg_id],
        )?;
        Ok(())
    }

    pub fn set_archived(&self, msg_id: &str, is_archived: bool) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE messages SET is_archived = ?1 WHERE id = ?2",
            params![is_archived as i32, msg_id],
        )?;
        Ok(())
    }

    pub fn mark_all_read(&self, account_id: Option<&str>) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let changed = if let Some(aid) = account_id {
            conn.execute(
                "UPDATE messages SET is_read = 1 WHERE account_id = ?1 AND is_read = 0",
                params![aid],
            )?
        } else {
            conn.execute("UPDATE messages SET is_read = 1 WHERE is_read = 0", [])?
        };
        Ok(changed)
    }

    pub fn counts_overview(&self) -> Result<(usize, usize, usize, usize)> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row(
            "SELECT (SELECT COUNT(*) FROM messages WHERE is_archived = 0),
                    (SELECT COUNT(*) FROM messages WHERE is_read = 0 AND is_archived = 0),
                    (SELECT COUNT(*) FROM messages WHERE is_starred = 1),
                    (SELECT COUNT(*) FROM messages)",
            [],
            |row| {
                Ok((
                    row.get::<_, i64>(0)? as usize,
                    row.get::<_, i64>(1)? as usize,
                    row.get::<_, i64>(2)? as usize,
                    row.get::<_, i64>(3)? as usize,
                ))
            },
        )?)
    }

    /// Aggregates received email counts by local calendar date and account.
    pub fn daily_mail_counts(&self, days: i64) -> Result<HashMap<NaiveDate, DailyMailCount>> {
        use chrono::{Duration, Local, TimeZone};
        let cutoff = (Local::now() - Duration::days(days.max(1) + 2)).timestamp();
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT date_ts, account_id FROM messages WHERE date_ts >= ?1")?;
        let mut rows = stmt.query(params![cutoff])?;
        let mut counts: HashMap<_, DailyMailCount> = HashMap::new();
        while let Some(row) = rows.next()? {
            let ts: i64 = row.get(0)?;
            if let Some(dt) = Local.timestamp_opt(ts, 0).single() {
                let account_id: String = row.get(1)?;
                let day = counts.entry(dt.date_naive()).or_default();
                day.total += 1;
                *day.by_account.entry(account_id).or_default() += 1;
            }
        }
        Ok(counts)
    }

    /// Clears ONLY cached emails, attachments, and resets mailbox sync cursors.
    /// Preserves all configured accounts, credentials, and app settings!
    pub fn clear_mail_cache(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(
            "DELETE FROM attachments;
             DELETE FROM messages;
             UPDATE mailboxes SET last_uid = 0;",
        )?;
        Ok(())
    }

    /// Factory reset: deletes ALL accounts, mailboxes, messages, attachments, and saved settings.
    pub fn reset_to_defaults(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(
            "DELETE FROM attachments;
             DELETE FROM messages;
             DELETE FROM mailboxes;
             DELETE FROM accounts;
             DELETE FROM settings;",
        )?;
        Ok(())
    }
}

fn build_fts_query(input: &str) -> String {
    let tokens: Vec<String> = input
        .split_whitespace()
        .filter(|t| !t.is_empty())
        .map(|t| {
            let escaped = t.replace('"', "");
            format!("\"{escaped}\"*")
        })
        .collect();
    if tokens.is_empty() {
        "\"\"".to_string()
    } else {
        tokens.join(" AND ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_fts_and_pagination_work() {
        let dir = PathBuf::from("I:\\RustCache\\temp\\bluebird_test_storage");
        let _ = std::fs::remove_dir_all(&dir);
        let db = MailDatabase::open(dir.join("test.sqlite")).unwrap();

        let acc = Account {
            id: "test-acc-1".into(),
            provider: ProviderKind::CustomImap,
            email: "tester@example.com".into(),
            display_name: "Test Mailbox".into(),
            auth_kind: AuthKind::AppPassword,
            server: ServerConfig {
                imap_host: "imap.example.com".into(),
                ..Default::default()
            },
            sync_state: SyncState::Idle,
            enabled: true,
            notifications_enabled: true,
            credential_ref: "cred-test-1".into(),
            unread_count: 0,
            last_sync_at: None,
        };
        db.upsert_account(&acc).unwrap();
        let mb = db.get_or_create_inbox(&acc.id).unwrap();

        let detail = MessageDetail {
            summary: MessageSummary {
                id: "t-msg-1".into(),
                account_id: acc.id.clone(),
                account_provider: acc.provider,
                account_email: acc.email.clone(),
                mailbox_id: mb.id.clone(),
                uid_validity: 1,
                uid: 10,
                message_id_header: "<t1@example.com>".into(),
                from_name: "Sender".into(),
                from_addr: "sender@example.com".into(),
                to_addr: acc.email.clone(),
                subject: "SQLite FTS5 Search Verification".into(),
                snippet: "Testing full text search indexing".into(),
                date_ts: Utc::now().timestamp(),
                is_read: false,
                is_starred: false,
                is_archived: false,
                has_attachments: true,
                body_cached: true,
            },
            body_text: "Hello from SQLite FTS5 local cache.".into(),
            body_html: None,
            attachments: vec![Attachment {
                id: "att-t1".into(),
                message_id: "t-msg-1".into(),
                filename: "spec.pdf".into(),
                mime_type: "application/pdf".into(),
                size_bytes: 1024,
                downloaded_path: None,
            }],
        };
        let inserted = db.upsert_message(&detail).unwrap();
        assert!(inserted);

        let mut reauthorized = acc.clone();
        reauthorized.credential_ref = "cred-replacement".into();
        db.upsert_account(&reauthorized).unwrap();
        assert_eq!(db.list_accounts().unwrap()[0].credential_ref, "cred-replacement");

        let (all, total) = db
            .query_messages(&MailQuery {
                limit: 50,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 1);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].account_provider, ProviderKind::CustomImap);

        // Existing accounts saved as CustomImap gain the 139 badge through their server settings.
        reauthorized.server.imap_host = "IMAP.10086.CN.".into();
        db.upsert_account(&reauthorized).unwrap();
        assert_eq!(db.list_accounts().unwrap()[0].provider, ProviderKind::ChinaMobile139);

        let (found, found_total) = db
            .query_messages(&MailQuery {
                search_text: Some("SQLite".into()),
                limit: 50,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(found_total, 1);
        assert_eq!(found[0].id, "t-msg-1");
        assert_eq!(found[0].account_provider, ProviderKind::ChinaMobile139);

        // Mark read locally, then re-upsert with server is_read=false -> must stay read!
        db.set_read("t-msg-1", true).unwrap();
        let inserted_again = db.upsert_message(&detail).unwrap();
        assert!(!inserted_again);
        let loaded = db.get_message_detail("t-msg-1").unwrap().unwrap();
        assert!(loaded.summary.is_read, "local read state must not be reset on resync");
        assert_eq!(loaded.summary.account_provider, ProviderKind::ChinaMobile139);
        assert_eq!(loaded.attachments.len(), 1);

        // Mark unread locally, then re-upsert with server is_read=true -> must stay unread!
        db.set_read("t-msg-1", false).unwrap();
        let mut server_seen = detail.clone();
        server_seen.summary.is_read = true;
        db.upsert_message(&server_seen).unwrap();
        let loaded2 = db.get_message_detail("t-msg-1").unwrap().unwrap();
        assert!(!loaded2.summary.is_read, "local unread state must not be reset on resync");

        assert_eq!(db.counts_overview().unwrap(), (1, 1, 0, 1));
        db.set_archived("t-msg-1", true).unwrap();
        assert_eq!(db.counts_overview().unwrap(), (0, 0, 0, 1));
        let date = chrono::Local
            .timestamp_opt(detail.summary.date_ts, 0)
            .single()
            .unwrap()
            .date_naive();
        let counts = db.daily_mail_counts(7).unwrap();
        assert_eq!(counts[&date].total, 1);
        assert_eq!(counts[&date].by_account[&acc.id], 1);
        db.set_archived("t-msg-1", false).unwrap();
        assert_eq!(db.counts_overview().unwrap(), (1, 1, 0, 1));

        // Verify clear_mail_cache keeps accounts intact!
        db.clear_mail_cache().unwrap();
        assert_eq!(db.list_accounts().unwrap().len(), 1);
        assert_eq!(db.counts_overview().unwrap().3, 0);

        // Verify reset_to_defaults clears everything
        db.reset_to_defaults().unwrap();
        assert!(db.list_accounts().unwrap().is_empty());

        // Verify low_performance_mode defaults to false (uncapped) and persists toggles
        let default_settings = db.load_settings().unwrap();
        assert!(!default_settings.low_performance_mode);

        let mut custom_settings = default_settings;
        custom_settings.low_performance_mode = true;
        db.save_settings(&custom_settings).unwrap();
        assert!(db.load_settings().unwrap().low_performance_mode);

        db.reset_to_defaults().unwrap();
        assert!(!db.load_settings().unwrap().low_performance_mode);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
