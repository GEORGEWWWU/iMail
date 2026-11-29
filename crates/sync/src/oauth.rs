use anyhow::{Context, Result, bail};
use chrono::Utc;
use domain::ProviderKind;
use rustls::pki_types::ServerName;
use serde::Deserialize;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::{build_tls_connector, proxy};

#[derive(Debug, Clone)]
pub struct OAuthTokenResult {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at_ts: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct TokenEndpointResponse {
    access_token: Option<String>,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
    error: Option<String>,
    error_description: Option<String>,
}

/// Runs a complete RFC 8252 loopback OAuth 2.0 PKCE flow:
/// 1. Binds an ephemeral local HTTP callback listener on `127.0.0.1:0`
/// 2. Opens the provider's official OAuth consent page in the system browser
/// 3. Receives `?code=...&state=...` and validates CSRF state
/// 4. Exchanges the authorization code at the provider's official `/token` endpoint (via system proxy if enabled)
pub async fn run_oauth_pkce_flow(
    kind: ProviderKind,
    client_id: &str,
    client_secret: Option<&str>,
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

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .context("无法绑定本地 OAuth 回调端口")?;
    let port = listener.local_addr()?.port();
    let pkce = providers::generate_pkce();
    let auth_url = providers::build_oauth_authorize_url(kind, client_id, port, &pkce)
        .ok_or_else(|| anyhow::anyhow!("当前服务商不支持 OAuth 2.0 授权"))?;

    platform_windows::open_external_url(&auth_url)
        .context("无法在默认浏览器打开 OAuth 授权页")?;

    let code = wait_for_loopback_code(listener, &pkce.state).await?;
    let redirect_uri = format!("http://127.0.0.1:{port}/oauth/callback");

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
    if let Some(secret) = client_secret.map(str::trim).filter(|s| !s.is_empty()) {
        form.push(("client_secret", secret.to_string()));
    }
    post_token_form(endpoint, &form).await
}

async fn wait_for_loopback_code(listener: TcpListener, expected_state: &str) -> Result<String> {
    let accept = tokio::time::timeout(Duration::from_secs(180), listener.accept())
        .await
        .context("等待浏览器 OAuth 授权回调超时（3 分钟）")??;
    let (mut stream, _) = accept;

    let mut buf = vec![0u8; 4096];
    let n = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut buf))
        .await
        .context("读取 OAuth 回调请求超时")??;
    let req = String::from_utf8_lossy(&buf[..n]);
    let target = req
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/");

    let parsed = url::Url::parse(&format!("http://127.0.0.1{target}"))
        .context("无法解析 OAuth 回调 URL")?;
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

    let result = if let Some(e) = err {
        Err(anyhow::anyhow!(
            "授权被拒绝或失败: {e}{}",
            err_desc.map(|d| format!(" ({d})")).unwrap_or_default()
        ))
    } else if state.as_deref() != Some(expected_state) {
        Err(anyhow::anyhow!("OAuth state 校验失败，请重试"))
    } else if let Some(c) = code {
        Ok(c)
    } else {
        Err(anyhow::anyhow!("OAuth 回调中缺少授权码 code"))
    };

    let (title, msg) = match &result {
        Ok(_) => (
            "iMail 授权成功",
            "已收到授权响应，正在完成令牌交换。你可以关闭此页面并返回 iMail。",
        ),
        Err(_) => (
            "iMail 授权未完成",
            "授权未能完成，请返回 iMail 查看具体错误提示。",
        ),
    };
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title></head>\
         <body style=\"font-family:system-ui,sans-serif;padding:40px;max-width:480px;margin:auto;color:#141416\">\
         <h2>{title}</h2><p>{msg}</p></body></html>"
    );
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
        html.len()
    );
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.shutdown().await;

    result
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

    let tcp = proxy::connect_tcp(&host, port).await?;
    let connector = build_tls_connector()?;
    let server_name = ServerName::try_from(host.clone())
        .map_err(|_| anyhow::anyhow!("Invalid token hostname: {host}"))?;
    let mut tls = tokio::time::timeout(Duration::from_secs(15), connector.connect(server_name, tcp))
        .await
        .context("OAuth 令牌端点 TLS 握手超时")??;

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

    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), tls.read_to_end(&mut raw))
        .await
        .context("读取 OAuth 令牌响应超时")??;

    let text = String::from_utf8_lossy(&raw);
    let Some((headers, resp_body)) = text.split_once("\r\n\r\n") else {
        bail!("OAuth 令牌端点返回了无效的 HTTP 响应");
    };
    let json_body = if headers.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        decode_chunked_body(resp_body)
    } else {
        resp_body.to_string()
    };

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

    Ok(OAuthTokenResult {
        access_token,
        refresh_token: payload.refresh_token,
        expires_at_ts,
    })
}

fn decode_chunked_body(input: &str) -> String {
    let mut out = String::new();
    let mut rest = input;
    while let Some((size_line, after_size)) = rest.split_once("\r\n") {
        let hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(len) = usize::from_str_radix(hex, 16) else {
            break;
        };
        if len == 0 || after_size.len() < len {
            break;
        }
        out.push_str(&after_size[..len]);
        rest = after_size[len..].strip_prefix("\r\n").unwrap_or("");
    }
    out
}
