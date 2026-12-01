use anyhow::{Context, Result, bail};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tracing::{debug, warn};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyKind {
    /// Bare Windows `host:port` (e.g. Clash/Mihomo/v2ray mixed port `127.0.0.1:7890`):
    /// tries SOCKS5 first (avoids HTTP CONNECT TLS 1.3 sniffer stalls on non-443 ports like 993),
    /// then falls back to HTTP CONNECT for HTTP-only proxies.
    AutoMixed,
    HttpConnect,
    Socks5,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyEndpoint {
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
}

/// Connects a TCP stream to `(target_host, target_port)`, transparently tunneling through
/// environment (`ALL_PROXY` / `HTTPS_PROXY` / `HTTP_PROXY`) or Windows system proxy
/// (`HKCU\...\Internet Settings`) when configured and not bypassed.
pub async fn connect_tcp(target_host: &str, target_port: u16) -> Result<TcpStream> {
    if let Some(proxy) = resolve_proxy_for_host(target_host) {
        debug!(
            "Connecting to {target_host}:{target_port} via {:?} proxy {}:{}",
            proxy.kind, proxy.host, proxy.port
        );
        match connect_via_proxy(&proxy, target_host, target_port).await {
            Ok(stream) => return Ok(stream),
            Err(err) => {
                warn!(
                    "Proxy {}:{} failed for {target_host}:{target_port} ({err}); falling back to direct TCP",
                    proxy.host, proxy.port
                );
            }
        }
    }

    let addr = format!("{target_host}:{target_port}");
    let stream = tokio::time::timeout(Duration::from_secs(15), TcpStream::connect(&addr))
        .await
        .context("TCP connection timed out")??;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

async fn connect_via_proxy(
    proxy: &ProxyEndpoint,
    target_host: &str,
    target_port: u16,
) -> Result<TcpStream> {
    let proxy_addr = format!("{}:{}", proxy.host, proxy.port);
    match proxy.kind {
        ProxyKind::AutoMixed => {
            // Try SOCKS5 first (fast & clean for Clash/Mihomo/v2ray mixed ports on IMAPS 993).
            if let Ok(mut s) =
                tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(&proxy_addr))
                    .await
                    .context("Proxy TCP connection timed out")?
            {
                let _ = s.set_nodelay(true);
                if socks5_tunnel(&mut s, target_host, target_port).await.is_ok() {
                    return Ok(s);
                }
            }
            // Fall back to HTTP CONNECT on a fresh socket for HTTP-only proxies.
            let mut s =
                tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(&proxy_addr))
                    .await
                    .context("Proxy TCP connection timed out")??;
            let _ = s.set_nodelay(true);
            http_connect_tunnel(&mut s, target_host, target_port).await?;
            Ok(s)
        }
        ProxyKind::HttpConnect => {
            let mut stream =
                tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(&proxy_addr))
                    .await
                    .context("Proxy TCP connection timed out")??;
            let _ = stream.set_nodelay(true);
            http_connect_tunnel(&mut stream, target_host, target_port).await?;
            Ok(stream)
        }
        ProxyKind::Socks5 => {
            let mut stream =
                tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(&proxy_addr))
                    .await
                    .context("Proxy TCP connection timed out")??;
            let _ = stream.set_nodelay(true);
            socks5_tunnel(&mut stream, target_host, target_port).await?;
            Ok(stream)
        }
    }
}

async fn http_connect_tunnel(
    stream: &mut TcpStream,
    target_host: &str,
    target_port: u16,
) -> Result<()> {
    let req = format!(
        "CONNECT {target_host}:{target_port} HTTP/1.1\r\nHost: {target_host}:{target_port}\r\nProxy-Connection: Keep-Alive\r\n\r\n"
    );
    tokio::time::timeout(Duration::from_secs(10), async {
        stream.write_all(req.as_bytes()).await?;
        stream.flush().await?;

        let mut buf = Vec::with_capacity(512);
        let mut byte = [0u8; 1];
        while buf.len() < 8192 {
            let n = stream.read(&mut byte).await?;
            if n == 0 {
                bail!("Proxy closed connection during HTTP CONNECT");
            }
            buf.push(byte[0]);
            if buf.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        let header = String::from_utf8_lossy(&buf);
        let status_line = header.lines().next().unwrap_or("");
        let ok = status_line.contains(" 200 ");
        if !ok {
            bail!("HTTP CONNECT proxy rejected tunnel: {status_line}");
        }
        Ok(())
    })
    .await
    .context("HTTP CONNECT proxy handshake timed out")?
}

async fn socks5_tunnel(
    stream: &mut TcpStream,
    target_host: &str,
    target_port: u16,
) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        // Greeting: SOCKS5, 1 auth method (0x00 = No Auth)
        stream.write_all(&[0x05, 0x01, 0x00]).await?;
        let mut resp = [0u8; 2];
        stream.read_exact(&mut resp).await?;
        if resp[0] != 0x05 || resp[1] != 0x00 {
            bail!("SOCKS5 proxy rejected no-auth handshake ({resp:?})");
        }

        // CONNECT request with ATYP=0x03 (domain name, resolved on proxy side)
        let host_bytes = target_host.as_bytes();
        if host_bytes.len() > 255 {
            bail!("Hostname too long for SOCKS5");
        }
        let mut req = Vec::with_capacity(7 + host_bytes.len());
        req.push(0x05); // VER
        req.push(0x01); // CMD = CONNECT
        req.push(0x00); // RSV
        req.push(0x03); // ATYP = DOMAINNAME
        req.push(host_bytes.len() as u8);
        req.extend_from_slice(host_bytes);
        req.extend_from_slice(&target_port.to_be_bytes());
        stream.write_all(&req).await?;
        stream.flush().await?;

        let mut head = [0u8; 4];
        stream.read_exact(&mut head).await?;
        if head[0] != 0x05 || head[1] != 0x00 {
            bail!("SOCKS5 CONNECT failed with reply code 0x{:02x}", head[1]);
        }
        // Consume bound address + port
        match head[3] {
            0x01 => {
                let mut skip = [0u8; 6];
                stream.read_exact(&mut skip).await?;
            }
            0x03 => {
                let mut len = [0u8; 1];
                stream.read_exact(&mut len).await?;
                let mut skip = vec![0u8; len[0] as usize + 2];
                stream.read_exact(&mut skip).await?;
            }
            0x04 => {
                let mut skip = [0u8; 18];
                stream.read_exact(&mut skip).await?;
            }
            other => bail!("Unknown SOCKS5 ATYP 0x{other:02x}"),
        }
        Ok(())
    })
    .await
    .context("SOCKS5 proxy handshake timed out")?
}

fn resolve_proxy_for_host(target_host: &str) -> Option<ProxyEndpoint> {
    if is_loopback_host(target_host) {
        return None;
    }

    // 1. Check standard environment variables first
    let no_proxy = std::env::var("NO_PROXY")
        .or_else(|_| std::env::var("no_proxy"))
        .unwrap_or_default();
    if !no_proxy.is_empty() && host_matches_bypass(target_host, &no_proxy) {
        return None;
    }

    for var in ["ALL_PROXY", "all_proxy", "HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
        if let Ok(raw) = std::env::var(var) {
            if let Some(ep) = parse_proxy_spec(&raw) {
                return Some(ep);
            }
        }
    }

    // 2. Fall back to Windows System Proxy (HKCU\...\Internet Settings)
    #[cfg(windows)]
    if let Some(sys) = platform_windows::read_windows_system_proxy() {
        if host_matches_bypass(target_host, &sys.bypass) {
            return None;
        }
        return parse_windows_proxy_server(&sys.server);
    }

    None
}

fn is_loopback_host(host: &str) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    lower == "localhost" || lower == "127.0.0.1" || lower == "::1"
}

pub fn parse_windows_proxy_server(raw: &str) -> Option<ProxyEndpoint> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Format A: single proxy "127.0.0.1:7890" or "http://127.0.0.1:7890"
    if !trimmed.contains('=') {
        if trimmed.contains("://") {
            return parse_proxy_spec(trimmed);
        }
        return parse_host_port(trimmed, ProxyKind::AutoMixed);
    }

    // Format B: per-protocol list "http=127.0.0.1:7890;https=127.0.0.1:7890;socks=127.0.0.1:7891"
    let mut socks = None;
    let mut https = None;
    let mut http = None;
    for part in trimmed.split(';') {
        let Some((scheme, addr)) = part.split_once('=') else {
            continue;
        };
        let scheme = scheme.trim().to_ascii_lowercase();
        let addr = addr.trim();
        match scheme.as_str() {
            "socks" | "socks5" => socks = parse_host_port(addr, ProxyKind::Socks5),
            "https" => https = parse_host_port(addr, ProxyKind::HttpConnect),
            "http" => http = parse_host_port(addr, ProxyKind::HttpConnect),
            _ => {}
        }
    }
    https.or(socks).or(http)
}

pub fn parse_proxy_spec(raw: &str) -> Option<ProxyEndpoint> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed
        .strip_prefix("socks5h://")
        .or_else(|| trimmed.strip_prefix("socks5://"))
        .or_else(|| trimmed.strip_prefix("socks://"))
    {
        return parse_host_port(rest, ProxyKind::Socks5);
    }
    if let Some(rest) = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
    {
        return parse_host_port(rest, ProxyKind::HttpConnect);
    }
    parse_host_port(trimmed, ProxyKind::HttpConnect)
}

fn parse_host_port(raw: &str, kind: ProxyKind) -> Option<ProxyEndpoint> {
    let clean = raw.trim().trim_end_matches('/');
    // Strip optional user:pass@ prefix
    let host_port = clean.rsplit('@').next().unwrap_or(clean);
    let (host, port_str) = host_port.rsplit_once(':')?;
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    let port: u16 = port_str.trim().parse().ok()?;
    if host.is_empty() || port == 0 {
        return None;
    }
    Some(ProxyEndpoint {
        kind,
        host: host.to_string(),
        port,
    })
}

pub fn host_matches_bypass(host: &str, bypass_list: &str) -> bool {
    let host_lower = host.trim().to_ascii_lowercase();
    for raw_rule in bypass_list.split([';', ',']) {
        let rule = raw_rule.trim().to_ascii_lowercase();
        if rule.is_empty() {
            continue;
        }
        if rule == "<local>" {
            if !host_lower.contains('.') {
                return true;
            }
            continue;
        }
        if rule == host_lower {
            return true;
        }
        if let Some(suffix) = rule.strip_prefix("*.") {
            if host_lower == suffix || host_lower.ends_with(&format!(".{suffix}")) {
                return true;
            }
        } else if let Some(prefix) = rule.strip_suffix('*') {
            if !prefix.is_empty() && host_lower.starts_with(prefix) {
                return true;
            }
        } else if rule.starts_with('.') && host_lower.ends_with(&rule) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_windows_and_url_proxy_specs() {
        assert_eq!(
            parse_windows_proxy_server("127.0.0.1:7890"),
            Some(ProxyEndpoint {
                kind: ProxyKind::AutoMixed,
                host: "127.0.0.1".into(),
                port: 7890,
            })
        );
        assert_eq!(
            parse_windows_proxy_server("http=127.0.0.1:7890;socks=127.0.0.1:7891"),
            Some(ProxyEndpoint {
                kind: ProxyKind::Socks5,
                host: "127.0.0.1".into(),
                port: 7891,
            })
        );
        assert_eq!(
            parse_proxy_spec("socks5://127.0.0.1:10808"),
            Some(ProxyEndpoint {
                kind: ProxyKind::Socks5,
                host: "127.0.0.1".into(),
                port: 10808,
            })
        );
    }

    #[test]
    fn matches_proxy_bypass_rules() {
        let bypass = "localhost;127.*;*.qq.com;<local>";
        assert!(host_matches_bypass("imap.qq.com", bypass));
        assert!(host_matches_bypass("127.0.0.1", bypass));
        assert!(host_matches_bypass("intranet", bypass));
        assert!(!host_matches_bypass("imap.gmail.com", bypass));
    }
}
