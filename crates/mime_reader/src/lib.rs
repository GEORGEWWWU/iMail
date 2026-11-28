use anyhow::{Result, bail};
use domain::Attachment;
use mail_parser::MessageParser;
use url::Url;

pub const MAX_RAW_MIME_BYTES: usize = 25 * 1024 * 1024; // 25 MB protection cap
pub const MAX_HTML_NODES: usize = 2000;
pub const MAX_TEXT_CHARS: usize = 200_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SafeBlock {
    Heading { level: u8, text: String },
    Paragraph(String),
    BulletItem(String),
    Quote(String),
    Code(String),
    Link { text: String, href: String, domain: String },
    RemoteImage { src: String, alt: String, domain: String },
}

#[derive(Debug, Clone)]
pub struct SafeDocument {
    pub blocks: Vec<SafeBlock>,
    pub remote_image_count: usize,
    pub stripped_unsafe_elements: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct ParsedMimeMessage {
    pub message_id: String,
    pub from_name: String,
    pub from_addr: String,
    pub to_addr: String,
    pub subject: String,
    pub snippet: String,
    pub date_ts: i64,
    pub body_text: String,
    pub body_html: Option<String>,
    pub attachments: Vec<Attachment>,
    /// Optional sender avatar image bytes extracted from inline RFC `Face` header or small inline image.
    pub sender_avatar_bytes: Option<(String, Vec<u8>)>,
}

/// Parses raw RFC 5322 MIME bytes with strict size protection.
pub fn parse_raw_mime(raw: &[u8], internal_msg_id: &str) -> Result<ParsedMimeMessage> {
    if raw.len() > MAX_RAW_MIME_BYTES {
        bail!(
            "MIME message exceeds safety limit ({} bytes > {} bytes)",
            raw.len(),
            MAX_RAW_MIME_BYTES
        );
    }

    let parsed = MessageParser::default()
        .parse(raw)
        .ok_or_else(|| anyhow::anyhow!("Failed to parse MIME message"))?;

    let message_id = parsed.message_id().unwrap_or_default().to_string();

    let (from_name, from_addr) = parsed
        .from()
        .and_then(|addrs| addrs.first())
        .map(|a| {
            let addr = a.address().unwrap_or("unknown@unknown").to_string();
            let name = a
                .name()
                .map(|n| n.to_string())
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| addr.clone());
            (name, addr)
        })
        .unwrap_or_else(|| ("Unknown Sender".into(), "unknown@unknown".into()));

    let to_addr = parsed
        .to()
        .and_then(|addrs| addrs.first())
        .and_then(|a| a.address())
        .unwrap_or("")
        .to_string();

    let subject = parsed
        .subject()
        .unwrap_or("(无主题 / No Subject)")
        .to_string();

    let date_ts = parsed
        .date()
        .map(|d| d.to_timestamp())
        .unwrap_or_else(|| 0);

    let mut body_text = parsed.body_text(0).map(|c| c.into_owned()).unwrap_or_default();
    let body_html = parsed.body_html(0).map(|c| c.into_owned());

    if body_text.is_empty() {
        if let Some(ref html) = body_html {
            let doc = html_to_safe_document(html);
            body_text = safe_document_to_plain(&doc);
        }
    }

    if body_text.len() > MAX_TEXT_CHARS {
        body_text.truncate(MAX_TEXT_CHARS);
    }

    let snippet: String = body_text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(140)
        .collect();

    let mut attachments = Vec::new();
    let mut sender_avatar_bytes: Option<(String, Vec<u8>)> = None;
    for part in parsed.attachments().take(64) {
        let filename = security::sanitize_filename(part.attachment_name().unwrap_or("attachment.bin"));
        let mime_type = part
            .content_type()
            .map(|ct| {
                if let Some(sub) = ct.subtype() {
                    format!("{}/{}", ct.ctype(), sub)
                } else {
                    ct.ctype().to_string()
                }
            })
            .unwrap_or_else(|| "application/octet-stream".into());
        let raw_bytes = part.raw_body();
        // Capture a small inline avatar/logo image (<= 150 KB) if present for Toast sender avatar
        if sender_avatar_bytes.is_none()
            && raw_bytes.len() > 128
            && raw_bytes.len() <= 150_000
            && (mime_type == "image/png" || mime_type == "image/jpeg")
        {
            let ext = if mime_type == "image/png" { "png" } else { "jpg" };
            sender_avatar_bytes = Some((ext.to_string(), raw_bytes.to_vec()));
        }
        attachments.push(Attachment {
            id: uuid::Uuid::new_v4().to_string(),
            message_id: internal_msg_id.to_string(),
            filename,
            mime_type,
            size_bytes: raw_bytes.len() as u64,
            downloaded_path: None,
        });
    }

    Ok(ParsedMimeMessage {
        message_id,
        from_name,
        from_addr,
        to_addr,
        subject,
        snippet,
        date_ts,
        body_text,
        body_html,
        attachments,
        sender_avatar_bytes,
    })
}

/// Converts untrusted HTML into a strictly sanitized, bounded list of native UI blocks.
/// Strips `<script>`, `<style>`, `<iframe>`, `<form>`, `<object>`, `<embed>`, and event handlers.
/// Remote images are converted into explicit `RemoteImage` placeholders (blocked by default).
pub fn html_to_safe_document(html: &str) -> SafeDocument {
    let mut blocks = Vec::new();
    let mut remote_image_count = 0usize;
    let mut stripped_unsafe_elements = 0usize;
    let mut truncated = false;

    let bytes = html.as_bytes();
    let mut i = 0usize;
    let mut skip_until_tag: Option<&'static str> = None;
    let mut current_tag = String::new();
    let mut current_text = String::new();
    let mut current_href: Option<String> = None;

    let flush_text = |tag: &str,
                      text: &mut String,
                      href: &mut Option<String>,
                      blocks: &mut Vec<SafeBlock>| {
        let cleaned = decode_html_entities(text.trim());
        text.clear();
        if cleaned.is_empty() {
            *href = None;
            return;
        }
        if blocks.len() >= MAX_HTML_NODES {
            return;
        }
        if let Some(url_str) = href.take() {
            if let Some(domain) = extract_safe_http_domain(&url_str) {
                blocks.push(SafeBlock::Link {
                    text: cleaned,
                    href: url_str,
                    domain,
                });
                return;
            }
        }
        match tag {
            "h1" => blocks.push(SafeBlock::Heading { level: 1, text: cleaned }),
            "h2" => blocks.push(SafeBlock::Heading { level: 2, text: cleaned }),
            "h3" | "h4" | "h5" | "h6" => blocks.push(SafeBlock::Heading { level: 3, text: cleaned }),
            "li" => blocks.push(SafeBlock::BulletItem(cleaned)),
            "blockquote" => blocks.push(SafeBlock::Quote(cleaned)),
            "pre" | "code" => blocks.push(SafeBlock::Code(cleaned)),
            _ => blocks.push(SafeBlock::Paragraph(cleaned)),
        }
    };

    while i < bytes.len() {
        if blocks.len() >= MAX_HTML_NODES {
            truncated = true;
            break;
        }
        if bytes[i] == b'<' {
            let Some(end_rel) = html[i..].find('>') else {
                break;
            };
            let tag_raw = &html[i + 1..i + end_rel];
            i += end_rel + 1;

            let trimmed = tag_raw.trim();
            if trimmed.starts_with("!--") {
                continue;
            }
            let is_closing = trimmed.starts_with('/');
            let tag_body = if is_closing { &trimmed[1..] } else { trimmed };
            let tag_name = tag_body
                .split(|c: char| c.is_whitespace() || c == '/')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();

            if let Some(skip_tag) = skip_until_tag {
                if is_closing && tag_name == skip_tag {
                    skip_until_tag = None;
                }
                continue;
            }

            if !is_closing {
                match tag_name.as_str() {
                    "script" => {
                        skip_until_tag = Some("script");
                        stripped_unsafe_elements += 1;
                        continue;
                    }
                    "style" => {
                        skip_until_tag = Some("style");
                        stripped_unsafe_elements += 1;
                        continue;
                    }
                    "iframe" | "object" | "embed" | "form" => {
                        stripped_unsafe_elements += 1;
                        continue;
                    }
                    "img" => {
                        if let Some(src) = extract_attr(tag_body, "src") {
                            let alt = extract_attr(tag_body, "alt")
                                .unwrap_or_else(|| "Remote Image".into());
                            let domain = extract_safe_http_domain(&src)
                                .unwrap_or_else(|| "external".into());
                            remote_image_count += 1;
                            blocks.push(SafeBlock::RemoteImage { src, alt, domain });
                        }
                        continue;
                    }
                    "a" => {
                        flush_text(&current_tag, &mut current_text, &mut current_href, &mut blocks);
                        current_href = extract_attr(tag_body, "href");
                        current_tag = "a".into();
                        continue;
                    }
                    "br" | "hr" => {
                        flush_text(&current_tag, &mut current_text, &mut current_href, &mut blocks);
                        continue;
                    }
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "p" | "li" | "blockquote"
                    | "pre" | "div" | "tr" => {
                        flush_text(&current_tag, &mut current_text, &mut current_href, &mut blocks);
                        current_tag = tag_name;
                        continue;
                    }
                    _ => continue,
                }
            } else {
                match tag_name.as_str() {
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "p" | "li" | "blockquote"
                    | "pre" | "a" | "div" | "tr" => {
                        flush_text(&current_tag, &mut current_text, &mut current_href, &mut blocks);
                        current_tag.clear();
                    }
                    _ => {}
                }
            }
        } else {
            let next_lt = html[i..].find('<').map(|p| i + p).unwrap_or(bytes.len());
            if skip_until_tag.is_none() {
                let chunk = &html[i..next_lt];
                for word in chunk.split_whitespace() {
                    if !current_text.is_empty() {
                        current_text.push(' ');
                    }
                    current_text.push_str(word);
                }
            }
            i = next_lt;
        }
    }

    flush_text(&current_tag, &mut current_text, &mut current_href, &mut blocks);

    SafeDocument {
        blocks,
        remote_image_count,
        stripped_unsafe_elements,
        truncated,
    }
}

pub fn safe_document_to_plain(doc: &SafeDocument) -> String {
    let mut out = String::new();
    for b in &doc.blocks {
        match b {
            SafeBlock::Heading { text, .. } => {
                out.push_str(text);
                out.push_str("\n\n");
            }
            SafeBlock::Paragraph(t) => {
                out.push_str(t);
                out.push_str("\n\n");
            }
            SafeBlock::BulletItem(t) => {
                out.push_str("• ");
                out.push_str(t);
                out.push('\n');
            }
            SafeBlock::Quote(t) => {
                out.push_str("> ");
                out.push_str(t);
                out.push_str("\n\n");
            }
            SafeBlock::Code(t) => {
                out.push_str(t);
                out.push_str("\n\n");
            }
            SafeBlock::Link { text, href, .. } => {
                out.push_str(&format!("{text} ({href})\n"));
            }
            SafeBlock::RemoteImage { alt, domain, .. } => {
                out.push_str(&format!("[Blocked Image: {alt} ({domain})]\n"));
            }
        }
    }
    out
}

pub fn extract_safe_http_domain(raw_url: &str) -> Option<String> {
    let parsed = Url::parse(raw_url.trim()).ok()?;
    match parsed.scheme() {
        "http" | "https" => parsed.host_str().map(|h| h.to_string()),
        _ => None,
    }
}

fn extract_attr(tag_body: &str, attr_name: &str) -> Option<String> {
    let lower = tag_body.to_ascii_lowercase();
    let needle = format!("{attr_name}=");
    let pos = lower.find(&needle)?;
    let rest = tag_body[pos + needle.len()..].trim_start();
    if let Some(stripped) = rest.strip_prefix('"') {
        let end = stripped.find('"')?;
        Some(stripped[..end].to_string())
    } else if let Some(stripped) = rest.strip_prefix('\'') {
        let end = stripped.find('\'')?;
        Some(stripped[..end].to_string())
    } else {
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '/')
            .unwrap_or(rest.len());
        Some(rest[..end].to_string())
    }
}

fn decode_html_entities(s: &str) -> String {
    s.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_scripts_and_blocks_remote_images() {
        let html = r#"
            <h1>标题</h1>
            <p>正文内容</p>
            <script>window.evil()</script>
            <iframe src="https://evil.test"></iframe>
            <img src="https://tracker.example.com/px.gif" alt="pixel" />
            <a href="https://rust-lang.org">Rust</a>
            <a href="javascript:alert(1)">BadLink</a>
        "#;
        let doc = html_to_safe_document(html);
        assert_eq!(doc.stripped_unsafe_elements, 2);
        assert_eq!(doc.remote_image_count, 1);
        let plain = safe_document_to_plain(&doc);
        assert!(!plain.contains("window.evil"));
        assert!(plain.contains("标题"));
        assert!(plain.contains("tracker.example.com"));
        assert!(!doc.blocks.iter().any(|b| matches!(b, SafeBlock::Link { href, .. } if href.starts_with("javascript:"))));
    }

    #[test]
    fn parses_chinese_mime_message() {
        let raw = b"From: =?UTF-8?B?5p6X6Z2S5bKQ?= <lin@example.com>\r\n\
To: user@qq.com\r\n\
Subject: =?UTF-8?B?5rWL6K+V5Lit5paH6YKu5Lu2?=\r\n\
Message-ID: <test-1@example.com>\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
\xE4\xBD\xA0\xE5\xA5\xBD Bluebird Mail!";
        let parsed = parse_raw_mime(raw, "m-1").unwrap();
        assert_eq!(parsed.from_name, "林青岐");
        assert_eq!(parsed.subject, "测试中文邮件");
        assert!(parsed.body_text.contains("你好 Bluebird Mail!"));
    }
}
