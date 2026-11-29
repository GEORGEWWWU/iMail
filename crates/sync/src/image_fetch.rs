use anyhow::{Context, Result, bail};
use rustls::pki_types::ServerName;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::{build_tls_connector, proxy};

const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024; // 4 MB per-image safety cap
const MIN_IMAGE_BYTES: usize = 96; // Ignore 1x1 tracking pixel beacons
const MAX_REDIRECTS: usize = 3;

fn url_cache_stem(url: &str) -> String {
    let digest = Sha256::digest(url.as_bytes());
    let mut hex = String::with_capacity(32);
    for b in &digest[..16] {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Checks if a remote image URL is already cached on disk (non-C: data directory).
pub fn cached_path_if_exists(url: &str, cache_dir: &Path) -> Option<PathBuf> {
    let stem = url_cache_stem(url);
    for ext in ["png", "jpg", "webp", "gif", "bmp"] {
        let p = cache_dir.join(format!("{stem}.{ext}"));
        if p.exists() {
            return Some(p);
        }
    }
    None
}

/// Detects valid raster image format from magic bytes so non-image payloads (HTML/JS/SVG) are rejected.
fn detect_image_ext(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 12 {
        return None;
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else if bytes.starts_with(b"BM") {
        Some("bmp")
    } else {
        None
    }
}

/// Fetches a remote HTTP/HTTPS image (via system proxy if configured), validates magic bytes & size,
/// caches it to `cache_dir`, and returns the local file path.
pub async fn fetch_or_cached(url: &str, cache_dir: &Path) -> Result<PathBuf> {
    if let Some(existing) = cached_path_if_exists(url, cache_dir) {
        return Ok(existing);
    }

    let mut current_url = url.trim().to_string();
    for _ in 0..=MAX_REDIRECTS {
        let parsed = url::Url::parse(&current_url).context("Invalid image URL")?;
        let scheme = parsed.scheme();
        if scheme != "https" && scheme != "http" {
            bail!("Unsupported image URL scheme: {scheme}");
        }
        let host = parsed
            .host_str()
            .ok_or_else(|| anyhow::anyhow!("Missing host in image URL"))?
            .to_string();
        let port = parsed
            .port_or_known_default()
            .unwrap_or(if scheme == "https" { 443 } else { 80 });
        let path = match parsed.query() {
            Some(q) => format!("{}?{q}", parsed.path()),
            None => parsed.path().to_string(),
        };

        let raw = if scheme == "https" {
            let tcp = proxy::connect_tcp(&host, port).await?;
            let connector = build_tls_connector()?;
            let server_name = ServerName::try_from(host.clone())
                .map_err(|_| anyhow::anyhow!("Invalid hostname: {host}"))?;
            let mut tls =
                tokio::time::timeout(Duration::from_secs(10), connector.connect(server_name, tcp))
                    .await
                    .context("Image TLS handshake timed out")??;
            http_get_bytes(&mut tls, &host, &path).await?
        } else {
            let mut tcp = proxy::connect_tcp(&host, port).await?;
            http_get_bytes(&mut tcp, &host, &path).await?
        };

        let (status, location, body) = parse_http_response(&raw)?;
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = location {
                current_url = parsed.join(&loc)?.to_string();
                continue;
            }
        }
        if status != 200 {
            bail!("Image HTTP status {status}");
        }
        if body.len() < MIN_IMAGE_BYTES {
            bail!("Skipped tracking pixel ({} bytes)", body.len());
        }
        let Some(ext) = detect_image_ext(&body) else {
            bail!("Response is not a supported raster image");
        };

        std::fs::create_dir_all(cache_dir)?;
        let out_path = cache_dir.join(format!("{}.{ext}", url_cache_stem(url)));
        std::fs::write(&out_path, &body)?;
        return Ok(out_path);
    }

    bail!("Too many redirects fetching image")
}

async fn http_get_bytes<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    host: &str,
    path: &str,
) -> Result<Vec<u8>> {
    let req = format!(
        "GET {path} HTTP/1.1\r\n\
         Host: {host}\r\n\
         User-Agent: iMail/1.0\r\n\
         Accept: image/webp,image/png,image/jpeg,image/gif,*/*;q=0.8\r\n\
         Connection: close\r\n\r\n"
    );
    tokio::time::timeout(Duration::from_secs(12), async {
        stream.write_all(req.as_bytes()).await?;
        stream.flush().await?;

        let mut buf = Vec::with_capacity(16 * 1024);
        let mut chunk = [0u8; 8192];
        loop {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            if buf.len() + n > MAX_IMAGE_BYTES + 32 * 1024 {
                bail!("Remote image exceeds 4 MB safety cap");
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        Ok(buf)
    })
    .await
    .context("Image download timed out")?
}

fn parse_http_response(raw: &[u8]) -> Result<(u16, Option<String>, Vec<u8>)> {
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| anyhow::anyhow!("Malformed HTTP response"))?;
    let header_str = String::from_utf8_lossy(&raw[..sep]);
    let status: u16 = header_str
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let mut location = None;
    let mut chunked = false;
    for line in header_str.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if kl == "location" {
                location = Some(val.to_string());
            } else if kl == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            }
        }
    }

    let body_slice = &raw[sep + 4..];
    let body = if chunked {
        decode_chunked_bytes(body_slice)
    } else {
        body_slice.to_vec()
    };
    Ok((status, location, body))
}

fn decode_chunked_bytes(mut input: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(pos) = input.windows(2).position(|w| w == b"\r\n") {
        let size_str = String::from_utf8_lossy(&input[..pos]);
        let hex = size_str.split(';').next().unwrap_or("").trim();
        let Ok(len) = usize::from_str_radix(hex, 16) else {
            break;
        };
        let rest = &input[pos + 2..];
        if len == 0 || rest.len() < len {
            break;
        }
        out.extend_from_slice(&rest[..len]);
        input = rest.get(len..).unwrap_or(&[]);
        if input.starts_with(b"\r\n") {
            input = &input[2..];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_valid_image_magic_bytes() {
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 1];
        assert_eq!(detect_image_ext(&png), Some("png"));
        let jpg = [0xFF, 0xD8, 0xFF, 0xE0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(detect_image_ext(&jpg), Some("jpg"));
        assert_eq!(detect_image_ext(b"<html><body>not an image</body></html>"), None);
    }
}
