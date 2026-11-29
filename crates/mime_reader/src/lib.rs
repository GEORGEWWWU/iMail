use anyhow::{Result, bail};
use domain::Attachment;
use mail_parser::MessageParser;
use url::Url;

pub const MAX_RAW_MIME_BYTES: usize = 25 * 1024 * 1024; // 25 MB protection cap
pub const MAX_HTML_NODES: usize = 2000;
pub const MAX_TEXT_CHARS: usize = 200_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub code: bool,
    /// Parsed RGB color (`0xRRGGBB`) from inline CSS `color:` or legacy `<font color=...>`.
    pub color_rgb: Option<u32>,
    /// Safe `http://` or `https://` target URL when inside an `<a href="...">`.
    pub href: Option<String>,
}

impl InlineSpan {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            bold: false,
            italic: false,
            underline: false,
            strikethrough: false,
            code: false,
            color_rgb: None,
            href: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SafeBlock {
    Heading {
        level: u8,
        spans: Vec<InlineSpan>,
        font_size_px: Option<f32>,
        align: TextAlign,
    },
    Paragraph {
        spans: Vec<InlineSpan>,
        font_size_px: Option<f32>,
        align: TextAlign,
    },
    BulletItem {
        spans: Vec<InlineSpan>,
    },
    Quote {
        spans: Vec<InlineSpan>,
    },
    Code(String),
    Button {
        text: String,
        href: String,
        domain: String,
        bg_rgb: u32,
        text_rgb: Option<u32>,
        align: TextAlign,
    },
    Divider,
    RemoteImage {
        src: String,
        alt: String,
        domain: String,
    },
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
        .unwrap_or(0);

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Paragraph,
    Heading(u8),
    BulletItem,
    Quote,
    Code,
}

#[derive(Debug, Clone)]
struct StyleFrame {
    tag: String,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    strikethrough: Option<bool>,
    code: bool,
    color_rgb: Option<u32>,
    bg_rgb: Option<u32>,
    font_size_px: Option<f32>,
    align: Option<TextAlign>,
    href: Option<String>,
    hidden: bool,
    block_kind: Option<BlockKind>,
}

#[derive(Debug, Clone, Default)]
struct ActiveStyle {
    bold: bool,
    italic: bool,
    underline: bool,
    strikethrough: bool,
    code: bool,
    color_rgb: Option<u32>,
    bg_rgb: Option<u32>,
    font_size_px: Option<f32>,
    align: TextAlign,
    href: Option<String>,
    hidden: bool,
    block_kind: Option<BlockKind>,
}

fn compute_active_style(stack: &[StyleFrame]) -> ActiveStyle {
    let mut s = ActiveStyle::default();
    for f in stack {
        if let Some(b) = f.bold {
            s.bold = b;
        }
        if let Some(i) = f.italic {
            s.italic = i;
        }
        if let Some(u) = f.underline {
            s.underline = u;
        }
        if let Some(st) = f.strikethrough {
            s.strikethrough = st;
        }
        if f.code {
            s.code = true;
        }
        if let Some(c) = f.color_rgb {
            s.color_rgb = Some(c);
        }
        if let Some(bg) = f.bg_rgb {
            s.bg_rgb = Some(bg);
        }
        if let Some(fs) = f.font_size_px {
            s.font_size_px = Some(fs);
        }
        if let Some(a) = f.align {
            s.align = a;
        }
        if let Some(ref h) = f.href {
            s.href = Some(h.clone());
        }
        if f.hidden {
            s.hidden = true;
        }
        if let Some(bk) = f.block_kind {
            s.block_kind = Some(bk);
        }
    }
    s
}

/// Converts untrusted HTML into a strictly sanitized, rich native document preserving:
/// - Flowing inline spans (bold, italic, underline, strikethrough, inline code, CSS colors, inline links)
/// - Inline `<br>` tight line breaks inside the same paragraph
/// - Styled headings (`<h1>`-`<h6>` and large CSS `font-size` table cells)
/// - Styled CTA buttons (accent-colored `<a>` or `<td>` containing a single link)
/// - Hidden email preheader suppression (`display:none`, `mso-hide:all`, `font-size:0`)
/// - Complete stripping of `<script>`, `<style>`, `<head>`, `<iframe>`, `<form>`, `<object>`, `<embed>`.
pub fn html_to_safe_document(html: &str) -> SafeDocument {
    let mut blocks = Vec::new();
    let mut remote_image_count = 0usize;
    let mut stripped_unsafe_elements = 0usize;
    let mut truncated = false;

    let bytes = html.as_bytes();
    let mut i = 0usize;
    let mut skip_until_tag: Option<&'static str> = None;
    let mut stack: Vec<StyleFrame> = Vec::with_capacity(24);

    let mut cur_spans: Vec<InlineSpan> = Vec::new();
    let mut cur_block_kind: Option<BlockKind> = None;
    let mut cur_font_size: Option<f32> = None;
    let mut cur_align: TextAlign = TextAlign::Left;
    let mut cur_button_bg: Option<u32> = None;
    let mut pending_space = false;

    let flush_block = |cur_spans: &mut Vec<InlineSpan>,
                       cur_block_kind: &mut Option<BlockKind>,
                       cur_font_size: &mut Option<f32>,
                       cur_align: &mut TextAlign,
                       cur_button_bg: &mut Option<u32>,
                       pending_space: &mut bool,
                       blocks: &mut Vec<SafeBlock>| {
        *pending_space = false;
        let spans = normalize_spans(std::mem::take(cur_spans));
        let kind = cur_block_kind.take().unwrap_or(BlockKind::Paragraph);
        let font_size = cur_font_size.take();
        let align = *cur_align;
        *cur_align = TextAlign::Left;
        let btn_bg = cur_button_bg.take();

        if spans.is_empty() || blocks.len() >= MAX_HTML_NODES {
            return;
        }

        // Detect CTA buttons: a single link span backed by an accent background color (on `<a>` or `<td>`).
        if spans.len() == 1 {
            if let Some(bg) = btn_bg {
                if is_accent_button_bg(bg) {
                    if let Some(ref href) = spans[0].href {
                        if let Some(domain) = extract_safe_http_domain(href) {
                            let label = spans[0].text.trim().to_string();
                            if !label.is_empty() && label.chars().count() <= 48 {
                                blocks.push(SafeBlock::Button {
                                    text: label,
                                    href: href.clone(),
                                    domain,
                                    bg_rgb: bg,
                                    text_rgb: spans[0].color_rgb,
                                    align,
                                });
                                return;
                            }
                        }
                    }
                }
            }
        }

        match kind {
            BlockKind::Code => {
                let text = spans_to_plain(&spans);
                if !text.trim().is_empty() {
                    blocks.push(SafeBlock::Code(text));
                }
            }
            BlockKind::Heading(level) => {
                blocks.push(SafeBlock::Heading {
                    level,
                    spans,
                    font_size_px: font_size,
                    align,
                });
            }
            BlockKind::BulletItem => {
                blocks.push(SafeBlock::BulletItem { spans });
            }
            BlockKind::Quote => {
                blocks.push(SafeBlock::Quote { spans });
            }
            BlockKind::Paragraph => {
                // Promote large-font single-line cells (e.g. Microsoft's 41px blue title) into Headings
                // so typography hierarchy matches webmail / QQ Mail faithfully.
                if let Some(fs) = font_size {
                    let plain_len = spans.iter().map(|s| s.text.chars().count()).sum::<usize>();
                    if fs >= 21.0 && plain_len <= 120 && !spans.iter().any(|s| s.text.contains('\n')) {
                        let level = if fs >= 28.0 { 1 } else { 2 };
                        blocks.push(SafeBlock::Heading {
                            level,
                            spans,
                            font_size_px: Some(fs),
                            align,
                        });
                        return;
                    }
                }
                blocks.push(SafeBlock::Paragraph {
                    spans,
                    font_size_px: font_size,
                    align,
                });
            }
        }
    };

    while i < bytes.len() {
        if blocks.len() >= MAX_HTML_NODES {
            truncated = true;
            break;
        }

        if bytes[i] == b'<' {
            // Handle HTML comments `<!-- ... -->` properly even if they contain `>`
            if html[i..].starts_with("<!--") {
                if let Some(end_c) = html[i + 4..].find("-->") {
                    i = i + 4 + end_c + 3;
                } else {
                    break;
                }
                continue;
            }
            let Some(end_rel) = find_tag_end(&html[i..]) else {
                break;
            };
            let tag_raw = &html[i + 1..i + end_rel];
            i += end_rel + 1;

            let trimmed = tag_raw.trim();
            if trimmed.is_empty() || trimmed.starts_with('!') || trimmed.starts_with('?') {
                continue;
            }
            let is_closing = trimmed.starts_with('/');
            let is_self_closing = !is_closing && trimmed.ends_with('/');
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
                        if !is_self_closing {
                            skip_until_tag = Some("script");
                        }
                        stripped_unsafe_elements += 1;
                        continue;
                    }
                    "style" => {
                        if !is_self_closing {
                            skip_until_tag = Some("style");
                        }
                        stripped_unsafe_elements += 1;
                        continue;
                    }
                    "head" => {
                        if !is_self_closing {
                            skip_until_tag = Some("head");
                        }
                        continue;
                    }
                    "title" => {
                        if !is_self_closing {
                            skip_until_tag = Some("title");
                        }
                        continue;
                    }
                    "noscript" => {
                        if !is_self_closing {
                            skip_until_tag = Some("noscript");
                        }
                        continue;
                    }
                    "svg" => {
                        if !is_self_closing {
                            skip_until_tag = Some("svg");
                        }
                        continue;
                    }
                    "iframe" | "object" | "embed" | "form" => {
                        stripped_unsafe_elements += 1;
                        continue;
                    }
                    "br" => {
                        let active = compute_active_style(&stack);
                        if !active.hidden && !cur_spans.is_empty() {
                            pending_space = false;
                            if let Some(last) = cur_spans.last_mut() {
                                if !last.text.ends_with("\n\n") {
                                    last.text.push('\n');
                                }
                            }
                        }
                        continue;
                    }
                    "hr" => {
                        flush_block(
                            &mut cur_spans,
                            &mut cur_block_kind,
                            &mut cur_font_size,
                            &mut cur_align,
                            &mut cur_button_bg,
                            &mut pending_space,
                            &mut blocks,
                        );
                        if blocks.len() < MAX_HTML_NODES {
                            blocks.push(SafeBlock::Divider);
                        }
                        continue;
                    }
                    "img" => {
                        let active = compute_active_style(&stack);
                        if active.hidden {
                            continue;
                        }
                        let css = parse_inline_css(extract_attr(tag_body, "style").as_deref().unwrap_or(""));
                        if css.hidden || is_tiny_tracker_img(tag_body) {
                            continue;
                        }
                        if let Some(src) = extract_attr(tag_body, "src") {
                            let src_decoded = decode_html_entities(src.trim());
                            if let Some(domain) = extract_safe_http_domain(&src_decoded) {
                                flush_block(
                                    &mut cur_spans,
                                    &mut cur_block_kind,
                                    &mut cur_font_size,
                                    &mut cur_align,
                                    &mut cur_button_bg,
                                    &mut pending_space,
                                    &mut blocks,
                                );
                                let alt = extract_attr(tag_body, "alt")
                                    .map(|a| decode_html_entities(&a))
                                    .unwrap_or_else(|| "Remote Image".into());
                                remote_image_count += 1;
                                if blocks.len() < MAX_HTML_NODES {
                                    blocks.push(SafeBlock::RemoteImage {
                                        src: src_decoded,
                                        alt,
                                        domain,
                                    });
                                }
                            }
                        }
                        continue;
                    }
                    _ => {}
                }

                let is_block = is_block_tag(&tag_name);
                if is_block {
                    flush_block(
                        &mut cur_spans,
                        &mut cur_block_kind,
                        &mut cur_font_size,
                        &mut cur_align,
                        &mut cur_button_bg,
                        &mut pending_space,
                        &mut blocks,
                    );
                }

                if !is_self_closing && !is_void_tag(&tag_name) {
                    let frame = build_style_frame(&tag_name, tag_body);
                    stack.push(frame);
                }
            } else {
                let is_block = is_block_tag(&tag_name);
                if is_block {
                    flush_block(
                        &mut cur_spans,
                        &mut cur_block_kind,
                        &mut cur_font_size,
                        &mut cur_align,
                        &mut cur_button_bg,
                        &mut pending_space,
                        &mut blocks,
                    );
                }
                // Pop matching frame from stack (gracefully handles unclosed tags in messy email HTML)
                if let Some(pos) = stack.iter().rposition(|f| f.tag == tag_name) {
                    stack.truncate(pos);
                }
            }
        } else {
            let next_lt = html[i..].find('<').map(|p| i + p).unwrap_or(bytes.len());
            if skip_until_tag.is_none() {
                let active = compute_active_style(&stack);
                if !active.hidden {
                    let raw_chunk = &html[i..next_lt];
                    let decoded = decode_html_entities(raw_chunk);
                    let in_pre = active.block_kind == Some(BlockKind::Code);
                    if in_pre {
                        if !decoded.is_empty() {
                            cur_block_kind = Some(BlockKind::Code);
                            push_span(&mut cur_spans, &decoded, &active);
                        }
                    } else {
                        let has_leading_ws = decoded
                            .chars()
                            .next()
                            .map(|c| c.is_whitespace())
                            .unwrap_or(false);
                        let has_trailing_ws = decoded
                            .chars()
                            .last()
                            .map(|c| c.is_whitespace())
                            .unwrap_or(false);
                        let collapsed = collapse_inline_whitespace(&decoded);
                        if collapsed.is_empty() {
                            if has_leading_ws && !cur_spans.is_empty() {
                                pending_space = true;
                            }
                        } else {
                            let need_space = (pending_space || has_leading_ws)
                                && !cur_spans.is_empty()
                                && !cur_spans
                                    .last()
                                    .map(|s| s.text.ends_with('\n') || s.text.ends_with(' '))
                                    .unwrap_or(false)
                                && !starts_with_cjk_closing_punct(&collapsed);
                            pending_space = has_trailing_ws;

                            if need_space {
                                // Keep the inter-span space outside link underlines so links look crisp.
                                if active.href.is_some() {
                                    if let Some(last) = cur_spans.last_mut() {
                                        if last.href.is_none() {
                                            last.text.push(' ');
                                        } else {
                                            cur_spans.push(InlineSpan::plain(" "));
                                        }
                                    }
                                } else {
                                    if let Some(last) = cur_spans.last_mut() {
                                        if last.href.is_some() {
                                            cur_spans.push(InlineSpan::plain(" "));
                                        } else {
                                            last.text.push(' ');
                                        }
                                    }
                                }
                            }

                            if cur_block_kind.is_none() {
                                cur_block_kind = active.block_kind;
                            }
                            if let Some(fs) = active.font_size_px {
                                cur_font_size = Some(cur_font_size.map_or(fs, |prev| prev.max(fs)));
                            }
                            if cur_align == TextAlign::Left && active.align != TextAlign::Left {
                                cur_align = active.align;
                            }
                            if let Some(bg) = active.bg_rgb {
                                if is_accent_button_bg(bg) {
                                    cur_button_bg = Some(bg);
                                }
                            }
                            push_span(&mut cur_spans, &collapsed, &active);
                        }
                    }
                }
            }
            i = next_lt;
        }
    }

    flush_block(
        &mut cur_spans,
        &mut cur_block_kind,
        &mut cur_font_size,
        &mut cur_align,
        &mut cur_button_bg,
        &mut pending_space,
        &mut blocks,
    );

    SafeDocument {
        blocks,
        remote_image_count,
        stripped_unsafe_elements,
        truncated,
    }
}

fn push_span(spans: &mut Vec<InlineSpan>, text: &str, style: &ActiveStyle) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut() {
        if last.bold == style.bold
            && last.italic == style.italic
            && last.underline == style.underline
            && last.strikethrough == style.strikethrough
            && last.code == style.code
            && last.color_rgb == style.color_rgb
            && last.href == style.href
        {
            last.text.push_str(text);
            return;
        }
    }
    spans.push(InlineSpan {
        text: text.to_string(),
        bold: style.bold,
        italic: style.italic,
        underline: style.underline,
        strikethrough: style.strikethrough,
        code: style.code,
        color_rgb: style.color_rgb,
        href: style.href.clone(),
    });
}

fn normalize_spans(mut spans: Vec<InlineSpan>) -> Vec<InlineSpan> {
    // Trim leading whitespace/newlines
    while let Some(first) = spans.first_mut() {
        let trimmed = first.text.trim_start_matches([' ', '\n', '\r', '\t']).to_string();
        if trimmed.is_empty() {
            spans.remove(0);
        } else {
            first.text = trimmed;
            break;
        }
    }
    // Trim trailing whitespace/newlines
    while let Some(last) = spans.last_mut() {
        let trimmed = last.text.trim_end_matches([' ', '\n', '\r', '\t']).to_string();
        if trimmed.is_empty() {
            spans.pop();
        } else {
            last.text = trimmed;
            break;
        }
    }
    spans
}

fn spans_to_plain(spans: &[InlineSpan]) -> String {
    let mut out = String::new();
    for sp in spans {
        out.push_str(&sp.text);
    }
    out
}

pub fn safe_document_to_plain(doc: &SafeDocument) -> String {
    let mut out = String::new();
    for b in &doc.blocks {
        match b {
            SafeBlock::Heading { spans, .. } => {
                out.push_str(&spans_to_plain(spans));
                out.push_str("\n\n");
            }
            SafeBlock::Paragraph { spans, .. } => {
                out.push_str(&spans_to_plain(spans));
                out.push_str("\n\n");
            }
            SafeBlock::BulletItem { spans } => {
                out.push_str("• ");
                out.push_str(&spans_to_plain(spans));
                out.push('\n');
            }
            SafeBlock::Quote { spans } => {
                out.push_str("> ");
                out.push_str(&spans_to_plain(spans));
                out.push_str("\n\n");
            }
            SafeBlock::Code(t) => {
                out.push_str(t);
                out.push_str("\n\n");
            }
            SafeBlock::Button { text, href, .. } => {
                out.push_str(&format!("[{text}] ({href})\n\n"));
            }
            SafeBlock::Divider => {
                out.push_str("---\n\n");
            }
            SafeBlock::RemoteImage { alt, domain, .. } => {
                out.push_str(&format!("[Image: {alt} ({domain})]\n"));
            }
        }
    }
    out
}

fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "div"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "li"
            | "ul"
            | "ol"
            | "blockquote"
            | "pre"
            | "tr"
            | "td"
            | "th"
            | "table"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "main"
            | "nav"
            | "aside"
            | "center"
    )
}

fn is_void_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area" | "base" | "br" | "col" | "embed" | "hr" | "img" | "input" | "link" | "meta" | "param" | "source" | "track" | "wbr"
    )
}

fn is_tiny_tracker_img(tag_body: &str) -> bool {
    let parse_dim = |attr: &str| -> Option<u32> {
        extract_attr(tag_body, attr)?
            .trim()
            .trim_end_matches("px")
            .parse::<u32>()
            .ok()
    };
    matches!((parse_dim("width"), parse_dim("height")), (Some(w), Some(h)) if w <= 2 && h <= 2)
}

fn find_tag_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    for (idx, &b) in bytes.iter().enumerate().skip(1) {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(idx);
        }
    }
    None
}

fn build_style_frame(tag_name: &str, tag_body: &str) -> StyleFrame {
    let css = parse_inline_css(extract_attr(tag_body, "style").as_deref().unwrap_or(""));

    let mut bold = css.bold;
    let mut italic = css.italic;
    let mut underline = css.underline;
    let mut strikethrough = css.strikethrough;
    let mut code = false;
    let mut color_rgb = css.color_rgb;
    let mut bg_rgb = css.bg_rgb;
    let mut font_size_px = css.font_size_px;
    let mut align = css.align;
    let mut href = None;
    let mut block_kind = None;

    if color_rgb.is_none() {
        if let Some(c) = extract_attr(tag_body, "color") {
            color_rgb = parse_css_color(&c);
        }
    }
    if bg_rgb.is_none() {
        if let Some(bg) = extract_attr(tag_body, "bgcolor") {
            bg_rgb = parse_css_color(&bg);
        }
    }
    if align.is_none() {
        if let Some(al) = extract_attr(tag_body, "align") {
            align = match al.trim().to_ascii_lowercase().as_str() {
                "center" => Some(TextAlign::Center),
                "right" => Some(TextAlign::Right),
                "left" => Some(TextAlign::Left),
                _ => None,
            };
        }
    }

    match tag_name {
        "b" | "strong" | "th" => bold = Some(true),
        "i" | "em" => italic = Some(true),
        "u" => underline = Some(true),
        "s" | "strike" | "del" => strikethrough = Some(true),
        "code" | "tt" | "kbd" => code = true,
        "small" => {
            if font_size_px.is_none() {
                font_size_px = Some(12.0);
            }
        }
        "center" => align = Some(TextAlign::Center),
        "a" => {
            if let Some(raw_href) = extract_attr(tag_body, "href") {
                let decoded = decode_html_entities(raw_href.trim());
                if extract_safe_http_domain(&decoded).is_some() {
                    href = Some(decoded);
                }
            }
        }
        "h1" => block_kind = Some(BlockKind::Heading(1)),
        "h2" => block_kind = Some(BlockKind::Heading(2)),
        "h3" | "h4" | "h5" | "h6" => block_kind = Some(BlockKind::Heading(3)),
        "li" => block_kind = Some(BlockKind::BulletItem),
        "blockquote" => block_kind = Some(BlockKind::Quote),
        "pre" => block_kind = Some(BlockKind::Code),
        _ => {}
    }

    StyleFrame {
        tag: tag_name.to_string(),
        bold,
        italic,
        underline,
        strikethrough,
        code,
        color_rgb,
        bg_rgb,
        font_size_px,
        align,
        href,
        hidden: css.hidden,
        block_kind,
    }
}

#[derive(Default)]
struct ParsedCss {
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    strikethrough: Option<bool>,
    color_rgb: Option<u32>,
    bg_rgb: Option<u32>,
    font_size_px: Option<f32>,
    align: Option<TextAlign>,
    hidden: bool,
}

fn parse_inline_css(style: &str) -> ParsedCss {
    let mut out = ParsedCss::default();
    if style.trim().is_empty() {
        return out;
    }
    for decl in style.split(';') {
        let Some((k, v)) = decl.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim().trim_end_matches("!important").trim();
        let val_lower = val.to_ascii_lowercase();

        match key.as_str() {
            "display" if val_lower == "none" => out.hidden = true,
            "visibility" if val_lower == "hidden" => out.hidden = true,
            "mso-hide" if val_lower == "all" => out.hidden = true,
            "opacity" if val_lower == "0" => out.hidden = true,
            "max-height" if val_lower == "0" || val_lower == "0px" => out.hidden = true,
            "font-weight" => {
                if val_lower == "bold" || val_lower == "bolder" {
                    out.bold = Some(true);
                } else if val_lower == "normal" {
                    out.bold = Some(false);
                } else if let Ok(n) = val_lower.parse::<u32>() {
                    out.bold = Some(n >= 600);
                }
            }
            "font-style" => {
                if val_lower == "italic" || val_lower == "oblique" {
                    out.italic = Some(true);
                } else if val_lower == "normal" {
                    out.italic = Some(false);
                }
            }
            "text-decoration" | "text-decoration-line" => {
                if val_lower.contains("underline") {
                    out.underline = Some(true);
                } else if val_lower == "none" {
                    out.underline = Some(false);
                }
                if val_lower.contains("line-through") {
                    out.strikethrough = Some(true);
                }
            }
            "color" => {
                if let Some(rgb) = parse_css_color(val) {
                    out.color_rgb = Some(rgb);
                }
            }
            "background-color" | "background" => {
                // Take the first recognizable color token from background shorthand
                for token in val.split_whitespace() {
                    if let Some(rgb) = parse_css_color(token) {
                        out.bg_rgb = Some(rgb);
                        break;
                    }
                }
                if out.bg_rgb.is_none() {
                    if let Some(rgb) = parse_css_color(val) {
                        out.bg_rgb = Some(rgb);
                    }
                }
            }
            "font-size" => {
                if let Some(px_val) = parse_font_size_px(&val_lower) {
                    if px_val <= 1.0 {
                        out.hidden = true;
                    } else {
                        out.font_size_px = Some(px_val);
                    }
                }
            }
            "text-align" => match val_lower.as_str() {
                "center" => out.align = Some(TextAlign::Center),
                "right" | "end" => out.align = Some(TextAlign::Right),
                "left" | "start" => out.align = Some(TextAlign::Left),
                _ => {}
            },
            _ => {}
        }
    }
    out
}

fn parse_font_size_px(v: &str) -> Option<f32> {
    if let Some(num) = v.strip_suffix("px") {
        return num.trim().parse::<f32>().ok();
    }
    if let Some(num) = v.strip_suffix("pt") {
        return num.trim().parse::<f32>().ok().map(|pt| pt * 1.333);
    }
    if let Some(num) = v.strip_suffix("rem").or_else(|| v.strip_suffix("em")) {
        return num.trim().parse::<f32>().ok().map(|em| em * 14.0);
    }
    None
}

fn parse_css_color(raw: &str) -> Option<u32> {
    let s = raw.trim().to_ascii_lowercase();
    if let Some(hex) = s.strip_prefix('#') {
        if hex.len() == 6 {
            return u32::from_str_radix(hex, 16).ok();
        }
        if hex.len() == 3 {
            let b = hex.as_bytes();
            let r = u8::from_str_radix(std::str::from_utf8(&[b[0], b[0]]).ok()?, 16).ok()? as u32;
            let g = u8::from_str_radix(std::str::from_utf8(&[b[1], b[1]]).ok()?, 16).ok()? as u32;
            let bl = u8::from_str_radix(std::str::from_utf8(&[b[2], b[2]]).ok()?, 16).ok()? as u32;
            return Some((r << 16) | (g << 8) | bl);
        }
        return None;
    }
    if let Some(inner) = s
        .strip_prefix("rgb(")
        .or_else(|| s.strip_prefix("rgba("))
        .and_then(|r| r.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').collect();
        if parts.len() >= 3 {
            let r = parts[0].trim().parse::<u8>().ok()? as u32;
            let g = parts[1].trim().parse::<u8>().ok()? as u32;
            let b = parts[2].trim().parse::<u8>().ok()? as u32;
            if parts.len() >= 4 {
                if let Ok(a) = parts[3].trim().parse::<f32>() {
                    if a <= 0.05 {
                        return None;
                    }
                }
            }
            return Some((r << 16) | (g << 8) | b);
        }
    }
    match s.as_str() {
        "black" => Some(0x000000),
        "white" => Some(0xFFFFFF),
        "gray" | "grey" => Some(0x707070),
        "red" => Some(0xDC2626),
        "blue" => Some(0x2563EB),
        "green" => Some(0x16A34A),
        "orange" => Some(0xEA580C),
        _ => None,
    }
}

/// Returns true if an RGB background color looks like a real solid CTA button (chromatic or dark pill),
/// filtering out white/near-white page/table backgrounds (`#FFFFFF`, `#F5F5F5`, `#FAFAFA`).
fn is_accent_button_bg(rgb: u32) -> bool {
    let r = ((rgb >> 16) & 0xFF) as i32;
    let g = ((rgb >> 8) & 0xFF) as i32;
    let b = (rgb & 0xFF) as i32;
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    let sat = max_c - min_c;
    // Accept vivid/chromatic button backgrounds (e.g. Microsoft blue #2672ec, Google blue, green, orange)
    // OR solid dark neutral CTA buttons (#111111, #18181B, #24292F)
    sat >= 35 || max_c <= 65
}

fn collapse_inline_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = false;
    for c in s.chars() {
        if matches!(c, '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' | '\u{00AD}') {
            continue;
        }
        if c.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(c);
            prev_ws = false;
        }
    }
    out.trim().to_string()
}

fn starts_with_cjk_closing_punct(s: &str) -> bool {
    matches!(
        s.chars().next(),
        Some('。' | '，' | '、' | '！' | '？' | '：' | '；' | '）' | '】' | '》' | '」' | '.' | ',' | '!' | '?' | ':' | ';')
    )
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
    let mut search_start = 0usize;
    while let Some(rel) = lower[search_start..].find(&needle) {
        let pos = search_start + rel;
        // Ensure attribute name boundary (preceded by whitespace) so `bgcolor=` doesn't match `color=`!
        let valid_boundary = pos == 0
            || tag_body.as_bytes()[pos - 1].is_ascii_whitespace()
            || tag_body.as_bytes()[pos - 1] == b'/';
        if !valid_boundary {
            search_start = pos + needle.len();
            continue;
        }
        let rest = tag_body[pos + needle.len()..].trim_start();
        if let Some(stripped) = rest.strip_prefix('"') {
            let end = stripped.find('"')?;
            return Some(stripped[..end].to_string());
        } else if let Some(stripped) = rest.strip_prefix('\'') {
            let end = stripped.find('\'')?;
            return Some(stripped[..end].to_string());
        } else {
            let end = rest
                .find(|c: char| c.is_whitespace() || c == '/')
                .unwrap_or(rest.len());
            return Some(rest[..end].to_string());
        }
    }
    None
}

fn decode_html_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(semi_rel) = s[i..].find(';') {
                if semi_rel <= 12 {
                    let entity = &s[i + 1..i + semi_rel];
                    if let Some(decoded) = decode_single_entity(entity) {
                        out.push_str(&decoded);
                        i += semi_rel + 1;
                        continue;
                    }
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn decode_single_entity(entity: &str) -> Option<String> {
    if let Some(hex) = entity.strip_prefix("#x").or_else(|| entity.strip_prefix("#X")) {
        let cp = u32::from_str_radix(hex, 16).ok()?;
        if cp == 0x00A0 {
            return Some(" ".into());
        }
        if matches!(cp, 0x200B | 0x200C | 0x200D | 0xFEFF | 0x00AD) {
            return Some(String::new());
        }
        return char::from_u32(cp).map(|c| c.to_string());
    }
    if let Some(dec) = entity.strip_prefix('#') {
        let cp = dec.parse::<u32>().ok()?;
        if cp == 0x00A0 {
            return Some(" ".into());
        }
        if matches!(cp, 0x200B | 0x200C | 0x200D | 0xFEFF | 0x00AD) {
            return Some(String::new());
        }
        return char::from_u32(cp).map(|c| c.to_string());
    }
    let mapped = match entity {
        "nbsp" => " ",
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "mdash" => "—",
        "ndash" => "–",
        "hellip" => "…",
        "copy" => "©",
        "reg" => "®",
        "trade" => "™",
        "middot" => "·",
        "bull" => "•",
        "lsquo" => "‘",
        "rsquo" => "’",
        "ldquo" => "“",
        "rdquo" => "”",
        "laquo" => "«",
        "raquo" => "»",
        "times" => "×",
        "zwnj" | "zwj" | "shy" => "",
        _ => return None,
    };
    Some(mapped.to_string())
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
        for b in &doc.blocks {
            if let SafeBlock::Paragraph { spans, .. } = b {
                assert!(!spans.iter().any(|s| {
                    s.href
                        .as_deref()
                        .map(|h| h.starts_with("javascript:"))
                        .unwrap_or(false)
                }));
            }
        }
    }

    #[test]
    fn preserves_microsoft_email_inline_links_heading_and_cta_button() {
        let html = r##"
            <div style="display:none">Hidden Preheader</div>
            <table>
              <tr><td style="font-size:17px; color:#707070;">Microsoft 帐户</td></tr>
              <tr><td style="font-size:41px; color:#2672ec;">新应用有权访问你的数据</td></tr>
              <tr><td style="font-size:14px; color:#2a2a2a;">
                iMail 已连接到 Microsoft 帐户 <a style="color:#2672ec;" href="https://account.live.com">do**t@outlook.com</a>。
              </td></tr>
              <tr><td>
                <table><tr><td bgcolor="#2672ec" style="background-color:#2672ec; padding:6px 20px;">
                  <a style="color:#ffffff; text-decoration:none;" href="https://account.live.com/consent/Manage">管理应用</a>
                </td></tr></table>
              </td></tr>
              <tr><td>也可以<a style="color:#2672ec;" href="https://account.live.com/optout">选择退出</a>或更改接收安全通知的位置。</td></tr>
              <tr><td>谢谢!<br/>Microsoft 帐户团队</td></tr>
            </table>
        "##;
        let doc = html_to_safe_document(html);
        let plain = safe_document_to_plain(&doc);
        assert!(!plain.contains("Hidden Preheader"));

        // Heading promoted with blue color & large font size
        assert!(doc.blocks.iter().any(|b| matches!(
            b,
            SafeBlock::Heading { spans, font_size_px: Some(fs), .. }
            if *fs > 30.0 && spans[0].text == "新应用有权访问你的数据" && spans[0].color_rgb == Some(0x2672ec)
        )));

        // Inline link stays inside the same paragraph without breaking punctuation onto a new line
        assert!(doc.blocks.iter().any(|b| matches!(
            b,
            SafeBlock::Paragraph { spans, .. }
            if spans_to_plain(spans) == "iMail 已连接到 Microsoft 帐户 do**t@outlook.com。"
                && spans.iter().any(|s| s.text == "do**t@outlook.com" && s.href.is_some())
        )));

        // CTA button detected with Microsoft blue background
        assert!(doc.blocks.iter().any(|b| matches!(
            b,
            SafeBlock::Button { text, bg_rgb: 0x2672ec, .. } if text == "管理应用"
        )));

        // Inline link between Chinese text stays on one line
        assert!(doc.blocks.iter().any(|b| matches!(
            b,
            SafeBlock::Paragraph { spans, .. }
            if spans_to_plain(spans) == "也可以选择退出或更改接收安全通知的位置。"
        )));

        // `<br/>` keeps sign-off together in a single block
        assert!(doc.blocks.iter().any(|b| matches!(
            b,
            SafeBlock::Paragraph { spans, .. }
            if spans_to_plain(spans) == "谢谢!\nMicrosoft 帐户团队"
        )));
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
