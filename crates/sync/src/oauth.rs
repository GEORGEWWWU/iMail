use anyhow::{Context, Result, bail};
use base64::Engine;
use chrono::Utc;
use domain::ProviderKind;
use rustls::pki_types::ServerName;
use serde::Deserialize;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::{build_tls_connector, proxy};

#[derive(Debug, Clone)]
pub struct OAuthTokenResult {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at_ts: Option<i64>,
    pub account_email: Option<String>,
    pub account_name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TokenEndpointResponse {
    access_token: Option<String>,
    refresh_token: Option<String>,
    id_token: Option<String>,
    expires_in: Option<i64>,
    error: Option<String>,
    error_description: Option<String>,
}

/// One-click Microsoft Account sign-in for Outlook / Hotmail / Live / Microsoft 365
/// using iMail's built-in Microsoft Entra ID Public Client (PKCE, zero client secret).
#[cfg(windows)]
pub async fn run_microsoft_account_login() -> Result<OAuthTokenResult> {
    run_oauth_pkce_flow(
        ProviderKind::Outlook,
        providers::DEFAULT_OUTLOOK_CLIENT_ID,
        None,
    )
    .await
}

/// Runs a complete RFC 8252 loopback OAuth 2.0 PKCE flow:
/// 1. Binds an ephemeral local HTTP callback listener (IPv4 + best-effort IPv6 on the same port)
/// 2. Opens the provider's official OAuth sign-in page in the system browser
/// 3. Receives `?code=...&state=...` and validates CSRF state (ignoring stray `/favicon.ico` hits)
/// 4. Exchanges the authorization code at the provider's official `/token` endpoint (via system proxy if enabled)
#[cfg(windows)]
pub async fn run_oauth_pkce_flow(
    kind: ProviderKind,
    client_id: &str,
    client_secret: Option<&str>,
) -> Result<OAuthTokenResult> {
    run_oauth_pkce_flow_with_browser(kind, client_id, client_secret, platform_windows::open_external_url).await
}

pub async fn run_oauth_pkce_flow_with_browser(
    kind: ProviderKind,
    client_id: &str,
    client_secret: Option<&str>,
    open_browser: impl FnOnce(&str) -> Result<()>,
) -> Result<OAuthTokenResult> {
    let client_id = client_id.trim();
    if client_id.is_empty() {
        bail!("请先填写有效的 OAuth 2.0 Client ID");
    }
    if providers::oauth_requires_client_secret(kind)
        && client_secret.map(|s| s.trim().is_empty()).unwrap_or(true)
    {
        bail!("Google 桌面端 OAuth 2.0 兑换令牌需要同时填写 Client ID 与 Client Secret");
    }

    let listener_v4 = TcpListener::bind("127.0.0.1:0")
        .await
        .context("无法绑定本地 OAuth 回调端口")?;
    let port = listener_v4.local_addr()?.port();
    // On Windows, `http://localhost:<port>` may resolve to either `::1` or `127.0.0.1`.
    // Best-effort bind IPv6 loopback on the same port so browser redirects always connect immediately.
    let listener_v6 = TcpListener::bind(format!("[::1]:{port}")).await.ok();

    let pkce = providers::generate_pkce();
    let auth_url = providers::build_oauth_authorize_url(kind, client_id, port, &pkce)
        .ok_or_else(|| anyhow::anyhow!("当前服务商不支持 OAuth 2.0 授权"))?;

    open_browser(&auth_url)
        .context("无法在默认浏览器打开授权登录页")?;

    let code = wait_for_loopback_code(listener_v4, listener_v6, &pkce.state).await?;
    let redirect_uri = providers::oauth_redirect_uri(kind, port);

    exchange_authorization_code(kind, client_id, client_secret, &code, &redirect_uri, &pkce.verifier).await
}

/// Refreshes an expired OAuth 2.0 access token using its stored `refresh_token`.
pub async fn refresh_oauth_token(
    kind: ProviderKind,
    client_id: &str,
    client_secret: Option<&str>,
    refresh_token: &str,
) -> Result<OAuthTokenResult> {
    let endpoint = providers::oauth_token_endpoint(kind)
        .ok_or_else(|| anyhow::anyhow!("Unsupported OAuth provider"))?;
    let mut form = vec![
        ("client_id", client_id.trim().to_string()),
        ("grant_type", "refresh_token".to_string()),
        ("refresh_token", refresh_token.trim().to_string()),
    ];
    if let Some(scope) = providers::oauth_refresh_scopes(kind) {
        form.push(("scope", scope.to_string()));
    }
    if let Some(secret) = client_secret.map(str::trim).filter(|s| !s.is_empty()) {
        form.push(("client_secret", secret.to_string()));
    }
    post_token_form(endpoint, &form).await
}

async fn exchange_authorization_code(
    kind: ProviderKind,
    client_id: &str,
    client_secret: Option<&str>,
    code: &str,
    redirect_uri: &str,
    code_verifier: &str,
) -> Result<OAuthTokenResult> {
    let endpoint = providers::oauth_token_endpoint(kind)
        .ok_or_else(|| anyhow::anyhow!("Unsupported OAuth provider"))?;
    let mut form = vec![
        ("client_id", client_id.trim().to_string()),
        ("grant_type", "authorization_code".to_string()),
        ("code", code.to_string()),
        ("redirect_uri", redirect_uri.to_string()),
        ("code_verifier", code_verifier.to_string()),
    ];
    if let Some(scope) = providers::oauth_scopes(kind) {
        if kind == ProviderKind::Outlook {
            form.push(("scope", scope.to_string()));
        }
    }
    if let Some(secret) = client_secret.map(str::trim).filter(|s| !s.is_empty()) {
        form.push(("client_secret", secret.to_string()));
    }
    post_token_form(endpoint, &form).await
}

async fn accept_dual_stack(
    listener_v4: &TcpListener,
    listener_v6: Option<&TcpListener>,
) -> std::io::Result<TcpStream> {
    if let Some(v6) = listener_v6 {
        tokio::select! {
            res = listener_v4.accept() => res.map(|(s, _)| s),
            res = v6.accept() => res.map(|(s, _)| s),
        }
    } else {
        listener_v4.accept().await.map(|(s, _)| s)
    }
}

async fn wait_for_loopback_code(
    listener_v4: TcpListener,
    listener_v6: Option<TcpListener>,
    expected_state: &str,
) -> Result<String> {
    let deadline = Instant::now() + Duration::from_secs(180);

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            bail!("等待浏览器登录回调超时（3 分钟）");
        }

        let mut stream = tokio::time::timeout(
            remaining,
            accept_dual_stack(&listener_v4, listener_v6.as_ref()),
        )
        .await
        .context("等待浏览器登录回调超时（3 分钟）")??;

        let mut buf = vec![0u8; 8192];
        let n = match tokio::time::timeout(Duration::from_secs(10), stream.read(&mut buf)).await {
            Ok(Ok(n)) if n > 0 => n,
            _ => continue,
        };
        let req = String::from_utf8_lossy(&buf[..n]);
        let target = req
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .unwrap_or("/");

        if target == "/favicon.ico" || target.starts_with("/favicon") {
            let _ = stream
                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
            let _ = stream.shutdown().await;
            continue;
        }

        let parsed = url::Url::parse(&format!("http://localhost{target}"))
            .context("无法解析登录回调 URL")?;
        let mut code = None;
        let mut state = None;
        let mut err = None;
        let mut err_desc = None;
        for (k, v) in parsed.query_pairs() {
            match k.as_ref() {
                "code" => code = Some(v.into_owned()),
                "state" => state = Some(v.into_owned()),
                "error" => err = Some(v.into_owned()),
                "error_description" => err_desc = Some(v.into_owned()),
                _ => {}
            }
        }

        if code.is_none() && err.is_none() {
            let _ = stream
                .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                .await;
            let _ = stream.shutdown().await;
            continue;
        }

        let result = if let Some(e) = err {
            Err(anyhow::anyhow!(
                "登录授权被拒绝或失败: {e}{}",
                err_desc.map(|d| format!(" ({d})")).unwrap_or_default()
            ))
        } else if state.as_deref() != Some(expected_state) {
            Err(anyhow::anyhow!("登录 state 安全校验失败，请重试"))
        } else if let Some(c) = code {
            Ok(c)
        } else {
            Err(anyhow::anyhow!("回调中缺少授权码 code"))
        };

        let (title, msg, accent) = match &result {
            Ok(_) => (
                "登录成功 · 正在返回 iMail",
                "已收到微软账户授权响应，iMail 正在自动完成邮箱配置。你可以直接关闭此标签页。",
                "#16A34A",
            ),
            Err(_) => (
                "登录未完成",
                "未能完成账户授权，请返回 iMail 查看具体提示并重试。",
                "#DC2626",
            ),
        };
        let html = format!(
            "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"color-scheme\" content=\"light dark\"><title>{title}</title>\
             <style>\
             :root{{--bg:#F4F4F5;--card:#FFFFFF;--text:#111827;--muted:#4B5563;--shadow:0 8px 30px rgba(0,0,0,.08)}}\
             @media(prefers-color-scheme:dark){{:root{{--bg:#0E0E10;--card:#1B1B1E;--text:#F4F4F5;--muted:#A1A1AA;--shadow:0 12px 36px rgba(0,0,0,.45)}}}}\
             body{{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;background:var(--bg);color:var(--text)}}\
             .card{{background:var(--card);color:var(--text);padding:32px 36px;border-radius:14px;max-width:440px;box-shadow:var(--shadow)}}\
             .dot{{display:inline-block;width:10px;height:10px;border-radius:50%;background:{accent};margin-right:9px;flex-shrink:0}}\
             h2{{margin:0 0 10px;font-size:18px;font-weight:600;color:var(--text);display:flex;align-items:center}}\
             p{{margin:0;font-size:14px;line-height:1.65;color:var(--muted)}}</style></head>\
             <body><div class=\"card\"><h2><span class=\"dot\"></span>{title}</h2><p>{msg}</p></div></body></html>"
        );
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
            html.len()
        );
        let _ = stream.write_all(resp.as_bytes()).await;
        let _ = stream.shutdown().await;

        return result;
    }
}

pub(crate) async fn connect_tls_with_retry(
    host: &str,
    port: u16,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>> {
    let connector = build_tls_connector()?;
    let server_name = ServerName::try_from(host.to_string())
        .map_err(|_| anyhow::anyhow!("Invalid TLS hostname: {host}"))?;
    let mut last_err = None;
    for attempt in 0..3u32 {
        match proxy::connect_tcp(host, port).await {
            Ok(tcp) => {
                match tokio::time::timeout(
                    Duration::from_secs(15),
                    connector.connect(server_name.clone(), tcp),
                )
                .await
                {
                    Ok(Ok(stream)) => return Ok(stream),
                    Ok(Err(e)) => last_err = Some(anyhow::Error::from(e)),
                    Err(_) => last_err = Some(anyhow::anyhow!("HTTPS TLS 握手超时")),
                }
            }
            Err(e) => last_err = Some(e),
        }
        if attempt < 2 {
            tokio::time::sleep(Duration::from_millis(if attempt == 0 { 300 } else { 700 })).await;
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("HTTPS 连接失败")))
}

async fn post_token_form(endpoint: &str, form: &[(&str, String)]) -> Result<OAuthTokenResult> {
    let parsed = url::Url::parse(endpoint)?;
    let host = parsed
        .host_str()
        .ok_or_else(|| anyhow::anyhow!("Invalid token URL host"))?
        .to_string();
    let port = parsed.port_or_known_default().unwrap_or(443);
    let path = match parsed.query() {
        Some(q) => format!("{}?{q}", parsed.path()),
        None => parsed.path().to_string(),
    };

    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(form.iter().map(|(k, v)| (*k, v.as_str())))
        .finish();

    let mut tls = connect_tls_with_retry(&host, port).await?;

    let req = format!(
        "POST {path} HTTP/1.1\r\n\
         Host: {host}\r\n\
         Content-Type: application/x-www-form-urlencoded\r\n\
         Accept: application/json\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n\
         {body}",
        body.len()
    );
    tls.write_all(req.as_bytes()).await?;
    tls.flush().await?;

    let raw = read_http_response_tolerant(&mut tls).await?;

    let Some(split_pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        bail!("OAuth 令牌端点返回了无效的 HTTP 响应");
    };
    let headers = String::from_utf8_lossy(&raw[..split_pos]);
    let body_bytes = &raw[split_pos + 4..];
    let decoded_bytes = if headers.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        decode_chunked_bytes(body_bytes)
    } else {
        body_bytes.to_vec()
    };
    let json_body = String::from_utf8_lossy(&decoded_bytes);

    let payload: TokenEndpointResponse = serde_json::from_str(json_body.trim())
        .with_context(|| format!("无法解析 OAuth 令牌响应: {}", json_body.trim()))?;

    if let Some(err) = payload.error {
        let desc = payload.error_description.unwrap_or_default();
        bail!("OAuth 令牌兑换失败: {err} {desc}");
    }
    let Some(access_token) = payload.access_token.filter(|t| !t.is_empty()) else {
        bail!("OAuth 响应中缺少 access_token");
    };
    let expires_at_ts = payload
        .expires_in
        .map(|secs| Utc::now().timestamp() + secs.max(60));

    let (mut account_email, mut account_name) = payload
        .id_token
        .as_deref()
        .map(extract_identity_from_jwt)
        .unwrap_or((None, None));
    if account_email.is_none() {
        let (fallback_email, fallback_name) = extract_identity_from_jwt(&access_token);
        account_email = fallback_email;
        if account_name.is_none() {
            account_name = fallback_name;
        }
    }

    Ok(OAuthTokenResult {
        access_token,
        refresh_token: payload.refresh_token,
        expires_at_ts,
        account_email,
        account_name,
    })
}

/// Extracts `(email, display_name)` from an OIDC `id_token` (or JWT `access_token`) payload.
pub fn extract_identity_from_jwt(jwt: &str) -> (Option<String>, Option<String>) {
    let Some(payload_b64) = jwt.split('.').nth(1) else {
        return (None, None);
    };
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload_b64.trim_end_matches('='))
        .ok();
    let Some(bytes) = decoded else {
        return (None, None);
    };
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return (None, None);
    };
    let email = ["email", "preferred_username", "upn", "unique_name"]
        .into_iter()
        .find_map(|key| {
            val.get(key)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| s.contains('@') && !s.is_empty())
                .map(ToString::to_string)
        });
    let name = val
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    (email, name)
}

/// Reads a full HTTP/1.1 response over TLS while cleanly tolerating peers/proxies
/// (such as Microsoft Entra ID / Azure Front Door with `Connection: close`) that drop
/// the TCP connection after sending the body without emitting a TLS `close_notify` alert.
pub(crate) async fn read_http_response_tolerant<S>(stream: &mut S) -> Result<Vec<u8>>
where
    S: tokio::io::AsyncRead + Unpin,
{
    let mut raw = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut header_end: Option<usize> = None;
    let mut content_length: Option<usize> = None;
    let mut is_chunked = false;

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            if header_end.is_some() {
                break;
            }
            bail!("读取 OAuth 令牌响应超时");
        }

        match tokio::time::timeout(remaining, stream.read(&mut chunk)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => {
                raw.extend_from_slice(&chunk[..n]);
                if header_end.is_none() {
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos + 4);
                        let hdr = String::from_utf8_lossy(&raw[..pos]);
                        for line in hdr.lines().skip(1) {
                            if let Some((name, val)) = line.split_once(':') {
                                let name = name.trim().to_ascii_lowercase();
                                let val = val.trim();
                                if name == "content-length" {
                                    content_length = val.parse::<usize>().ok();
                                } else if name == "transfer-encoding"
                                    && val.to_ascii_lowercase().contains("chunked")
                                {
                                    is_chunked = true;
                                }
                            }
                        }
                    }
                }
                if let Some(body_start) = header_end {
                    let body = &raw[body_start..];
                    if let Some(expected) = content_length {
                        if body.len() >= expected {
                            break;
                        }
                    } else if is_chunked && chunked_body_complete(body) {
                        break;
                    }
                }
            }
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof && header_end.is_some() => {
                // Peer closed TCP after delivering the HTTP payload without TLS close_notify.
                break;
            }
            Ok(Err(e)) => return Err(e.into()),
            Err(_) => {
                if header_end.is_some() {
                    break;
                }
                bail!("读取 OAuth 令牌响应超时");
            }
        }
    }
    Ok(raw)
}

fn chunked_body_complete(input: &[u8]) -> bool {
    let mut rest = input;
    while let Some(pos) = rest.windows(2).position(|w| w == b"\r\n") {
        let size_line = String::from_utf8_lossy(&rest[..pos]);
        let hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(len) = usize::from_str_radix(hex, 16) else {
            return false;
        };
        let after_size = &rest[pos + 2..];
        if len == 0 {
            return after_size.starts_with(b"\r\n") || after_size.windows(4).any(|w| w == b"\r\n\r\n");
        }
        if after_size.len() < len + 2 {
            return false;
        }
        rest = &after_size[len + 2..];
    }
    false
}

pub(crate) fn decode_chunked_bytes(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = input;
    while let Some(pos) = rest.windows(2).position(|w| w == b"\r\n") {
        let size_line = String::from_utf8_lossy(&rest[..pos]);
        let hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(len) = usize::from_str_radix(hex, 16) else {
            break;
        };
        let after_size = &rest[pos + 2..];
        if len == 0 || after_size.len() < len {
            break;
        }
        out.extend_from_slice(&after_size[..len]);
        rest = after_size[len..].strip_prefix(b"\r\n").unwrap_or(&[]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_email_and_name_from_microsoft_id_token() {
        let header = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256"}"#);
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
            r#"{"preferred_username":"alice@outlook.com","name":"Alice Wu"}"#,
        );
        let jwt = format!("{header}.{payload}.sig");
        let (email, name) = extract_identity_from_jwt(&jwt);
        assert_eq!(email.as_deref(), Some("alice@outlook.com"));
        assert_eq!(name.as_deref(), Some("Alice Wu"));

        let payload2 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
            r#"{"email":"bob@hotmail.com","preferred_username":"bob_live@hotmail.com"}"#,
        );
        let (email2, name2) = extract_identity_from_jwt(&format!("{header}.{payload2}.sig"));
        assert_eq!(email2.as_deref(), Some("bob@hotmail.com"));
        assert_eq!(name2, None);
    }

    #[test]
    fn decodes_chunked_utf8_response_safely() {
        let body = b"{\"name\":\"\xe5\xbc\xa0\xe4\xb8\x89\"}";
        let chunk = format!("{:x}\r\n", body.len());
        let mut raw = Vec::new();
        raw.extend_from_slice(chunk.as_bytes());
        raw.extend_from_slice(body);
        raw.extend_from_slice(b"\r\n0\r\n\r\n");
        assert!(chunked_body_complete(&raw));
        let decoded = decode_chunked_bytes(&raw);
        assert_eq!(decoded, body);
    }

    #[tokio::test]
    async fn reads_http_response_despite_missing_tls_close_notify() {
        struct EofAfterPayload {
            data: Vec<u8>,
            pos: usize,
        }
        impl tokio::io::AsyncRead for EofAfterPayload {
            fn poll_read(
                mut self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
                buf: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                if self.pos < self.data.len() {
                    let rem = &self.data[self.pos..];
                    let take = rem.len().min(buf.remaining());
                    buf.put_slice(&rem[..take]);
                    self.pos += take;
                    std::task::Poll::Ready(Ok(()))
                } else {
                    std::task::Poll::Ready(Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "peer closed connection without sending TLS close_notify",
                    )))
                }
            }
        }

        let payload = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"access_token\":\"ok\"}";
        let mut stream = EofAfterPayload {
            data: payload.to_vec(),
            pos: 0,
        };
        let raw = read_http_response_tolerant(&mut stream).await.unwrap();
        assert_eq!(raw, payload);
    }
}
