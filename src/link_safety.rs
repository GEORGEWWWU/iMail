use serde::Deserialize;
#[cfg(windows)]
use platform_windows::update::HttpBody;
#[cfg(target_os = "android")]
use crate::platform::HttpBody;
use std::net::IpAddr;
use std::time::Instant;
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LinkSafetyLevel {
    Safe,
    Caution,
    Dangerous,
}

#[derive(Debug, Clone)]
pub struct LinkCheckItem {
    pub label_zh: String,
    pub label_en: String,
    pub detail_zh: String,
    pub detail_en: String,
    pub severity: LinkSafetyLevel,
}

#[derive(Debug, Clone)]
pub struct LinkSafetyReport {
    pub url: String,
    pub host: String,
    pub scheme: String,
    pub level: LinkSafetyLevel,
    pub summary_zh: String,
    pub summary_en: String,
    pub items: Vec<LinkCheckItem>,
    pub elapsed_ms: u64,
}

const SHORTENER_HOSTS: &[&str] = &[
    "t.co",
    "bit.ly",
    "tinyurl.com",
    "dwz.cn",
    "url.cn",
    "t.cn",
    "is.gd",
    "rebrand.ly",
    "cutt.ly",
    "shorturl.at",
    "s.id",
    "rb.gy",
    "ow.ly",
    "suo.im",
    "mrw.so",
];

const DANGEROUS_EXTENSIONS: &[&str] = &[
    ".exe", ".msi", ".bat", ".cmd", ".scr", ".ps1", ".vbs", ".vbe", ".js", ".jse", ".jar",
    ".apk", ".dmg", ".iso", ".hta", ".lnk", ".pif", ".com",
];

const HIGH_ABUSE_TLDS: &[&str] = &[
    ".tk", ".ml", ".ga", ".cf", ".gq", ".xyz", ".top", ".buzz", ".click", ".work", ".zip",
    ".mov", ".loan", ".gq",
];

const PHISHING_KEYWORDS: &[&str] = &[
    "login", "signin", "verify", "account", "password", "wallet", "bank", "security", "update",
    "confirm", "billing", "invoice", "support",
];

/// Runs instant local URL heuristics + parallel Mainland-China-accessible online security checks
/// (AliDNS DoH + Cloudflare Security DoH 1.1.1.2 + URLhaus abuse.ch).
pub async fn check_link_safety(raw_url: String) -> LinkSafetyReport {
    let started = Instant::now();
    let parsed = match Url::parse(&raw_url) {
        Ok(u) if matches!(u.scheme(), "http" | "https") => u,
        _ => {
            return LinkSafetyReport {
                url: raw_url,
                host: String::new(),
                scheme: "invalid".into(),
                level: LinkSafetyLevel::Dangerous,
                summary_zh: "无效或不受支持的链接协议，已拦截风险访问".into(),
                summary_en: "Invalid or unsupported URL scheme".into(),
                items: vec![LinkCheckItem {
                    label_zh: "协议校验".into(),
                    label_en: "Protocol".into(),
                    detail_zh: "仅允许 http:// 或 https:// 链接".into(),
                    detail_en: "Only http:// and https:// URLs are allowed".into(),
                    severity: LinkSafetyLevel::Dangerous,
                }],
                elapsed_ms: started.elapsed().as_millis() as u64,
            };
        }
    };

    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    let scheme = parsed.scheme().to_string();
    let mut items = run_local_heuristics(&parsed, &host);

    let is_ip = host.parse::<IpAddr>().is_ok()
        || (host.starts_with('[') && host.ends_with(']'));

    // Run online checks in parallel with strict 3.2s overall timeout so UI never stalls.
    let url_for_uh = raw_url.clone();
    let host_for_ali = host.clone();
    let host_for_cf = host.clone();

    let ali_handle = tokio::task::spawn_blocking(move || {
        if is_ip || host_for_ali.is_empty() {
            return None;
        }
        check_alidns(&host_for_ali)
    });

    let cf_handle = tokio::task::spawn_blocking(move || {
        if is_ip || host_for_cf.is_empty() {
            return None;
        }
        check_cloudflare_security_dns(&host_for_cf)
    });

    let uh_handle = tokio::task::spawn_blocking(move || check_urlhaus(&url_for_uh));

    let online_timeout = std::time::Duration::from_millis(3200);
    let (ali_res, cf_res, uh_res) = tokio::join!(
        tokio::time::timeout(online_timeout, ali_handle),
        tokio::time::timeout(online_timeout, cf_handle),
        tokio::time::timeout(online_timeout, uh_handle),
    );

    let ali_resolved = match ali_res {
        Ok(Ok(Some(res))) => {
            let resolved = res.resolved;
            items.push(res.item);
            resolved
        }
        _ => false,
    };

    if let Ok(Ok(Some(cf_item))) = cf_res {
        // Only treat Cloudflare 0.0.0.0 block as confirmed dangerous when it explicitly blocked
        // (even if AliDNS timed out, 0.0.0.0 from security.cloudflare-dns.com is an explicit block).
        let _ = ali_resolved;
        items.push(cf_item);
    }

    if let Ok(Ok(Some(uh_item))) = uh_res {
        items.push(uh_item);
    }

    let level = items
        .iter()
        .map(|i| i.severity)
        .max()
        .unwrap_or(LinkSafetyLevel::Safe);

    let (summary_zh, summary_en) = match level {
        LinkSafetyLevel::Safe => (
            "未发现明显安全风险，可放心前往".into(),
            "No obvious security risks detected".into(),
        ),
        LinkSafetyLevel::Caution => (
            "存在需要注意的风险特征，请核实完整网址后再决定是否前往".into(),
            "Some risk indicators found — verify the full URL before opening".into(),
        ),
        LinkSafetyLevel::Dangerous => (
            "检测到高危安全风险（疑似恶意/钓鱼/危险下载），强烈建议取消访问".into(),
            "High security risk detected (malicious, phishing, or dangerous download)".into(),
        ),
    };

    LinkSafetyReport {
        url: raw_url,
        host,
        scheme,
        level,
        summary_zh,
        summary_en,
        items,
        elapsed_ms: started.elapsed().as_millis() as u64,
    }
}

pub fn run_local_heuristics(parsed: &Url, host: &str) -> Vec<LinkCheckItem> {
    let mut items = Vec::new();

    // 1. HTTPS encryption
    if parsed.scheme() == "https" {
        items.push(LinkCheckItem {
            label_zh: "传输加密".into(),
            label_en: "Encryption".into(),
            detail_zh: "HTTPS 加密连接".into(),
            detail_en: "Encrypted HTTPS connection".into(),
            severity: LinkSafetyLevel::Safe,
        });
    } else {
        items.push(LinkCheckItem {
            label_zh: "传输加密".into(),
            label_en: "Encryption".into(),
            detail_zh: "未加密的 HTTP 明文链接，存在窃听或篡改风险".into(),
            detail_en: "Unencrypted HTTP link (susceptible to tampering)".into(),
            severity: LinkSafetyLevel::Caution,
        });
    }

    // 2. Credential-in-URL phishing trick (https://trusted.com@evil.com)
    if !parsed.username().is_empty() || parsed.password().is_some() {
        items.push(LinkCheckItem {
            label_zh: "网址伪装".into(),
            label_en: "URL Spoofing".into(),
            detail_zh: "链接包含 @ 认证前缀，常用于钓鱼伪装真实域名".into(),
            detail_en: "URL contains embedded credentials (@), commonly used in phishing".into(),
            severity: LinkSafetyLevel::Dangerous,
        });
    }

    // 3. Raw IP address host
    let is_ip = host.parse::<IpAddr>().is_ok()
        || (host.starts_with('[') && host.ends_with(']'));
    if is_ip {
        items.push(LinkCheckItem {
            label_zh: "IP 直连".into(),
            label_en: "Raw IP Host".into(),
            detail_zh: "目标为纯 IP 地址而非正规域名，请谨慎核实来源".into(),
            detail_en: "Target uses a raw IP address instead of a domain name".into(),
            severity: LinkSafetyLevel::Caution,
        });
    }

    // 4. Punycode / IDN homograph
    if host.contains("xn--") {
        items.push(LinkCheckItem {
            label_zh: "国际化域名".into(),
            label_en: "IDN / Punycode".into(),
            detail_zh: "包含 Punycode 编码域名（xn--），需警惕形近字仿冒".into(),
            detail_en: "Contains Punycode (xn--); watch out for lookalike domain spoofing".into(),
            severity: LinkSafetyLevel::Caution,
        });
    }

    // 5. Non-standard port
    if let Some(port) = parsed.port() {
        if port != 80 && port != 443 {
            items.push(LinkCheckItem {
                label_zh: "非常规端口".into(),
                label_en: "Custom Port".into(),
                detail_zh: format!("使用了非常规端口 :{port}"),
                detail_en: format!("Uses non-standard port :{port}"),
                severity: LinkSafetyLevel::Caution,
            });
        }
    }

    // 6. URL shortener
    if SHORTENER_HOSTS
        .iter()
        .any(|s| host == *s || host.ends_with(&format!(".{s}")))
    {
        items.push(LinkCheckItem {
            label_zh: "短链接跳转".into(),
            label_en: "URL Shortener".into(),
            detail_zh: "短链接隐藏了最终跳转目标，请确认发件人可信".into(),
            detail_en: "Shortened URL hides the final destination".into(),
            severity: LinkSafetyLevel::Caution,
        });
    }

    // 7. Dangerous executable download extension
    let path_lower = parsed.path().to_ascii_lowercase();
    if let Some(ext) = DANGEROUS_EXTENSIONS
        .iter()
        .find(|ext| path_lower.ends_with(*ext))
    {
        items.push(LinkCheckItem {
            label_zh: "可执行文件下载".into(),
            label_en: "Executable Download".into(),
            detail_zh: format!("链接指向高危可执行/脚本文件（{ext}）"),
            detail_en: format!("Points directly to an executable/script file ({ext})"),
            severity: LinkSafetyLevel::Dangerous,
        });
    }

    // 8. Suspicious phishing keywords on high-abuse TLDs
    let has_abuse_tld = HIGH_ABUSE_TLDS.iter().any(|tld| host.ends_with(tld));
    if has_abuse_tld {
        let full_lower = parsed.as_str().to_ascii_lowercase();
        if PHISHING_KEYWORDS.iter().any(|kw| full_lower.contains(kw)) {
            items.push(LinkCheckItem {
                label_zh: "高风险域名特征".into(),
                label_en: "Suspicious Domain".into(),
                detail_zh: "高滥用后缀域名包含登录/验证/账户等敏感关键词".into(),
                detail_en: "High-abuse TLD combined with sensitive login/account keywords".into(),
                severity: LinkSafetyLevel::Caution,
            });
        }
    }

    items
}

struct AliDnsOutcome {
    resolved: bool,
    item: LinkCheckItem,
}

#[derive(Deserialize)]
struct DohResponse {
    #[serde(rename = "Status")]
    status: i32,
    #[serde(rename = "Answer", default)]
    answer: Vec<DohAnswer>,
}

#[derive(Deserialize)]
struct DohAnswer {
    #[serde(default)]
    data: String,
}

fn check_alidns(host: &str) -> Option<AliDnsOutcome> {
    let url = Url::parse(&format!(
        "https://dns.alidns.com/resolve?name={host}&type=A"
    ))
    .ok()?;
    let (status, bytes) =
        HttpBody::request_bytes("GET", &url, &[], None, 2200, 16_384)
            .ok()?;
    if status != 200 {
        return None;
    }
    let parsed: DohResponse = serde_json::from_slice(&bytes).ok()?;
    if parsed.status == 0 && !parsed.answer.is_empty() {
        Some(AliDnsOutcome {
            resolved: true,
            item: LinkCheckItem {
                label_zh: "阿里 DNS 解析".into(),
                label_en: "AliDNS Resolution".into(),
                detail_zh: "域名解析正常".into(),
                detail_en: "Domain resolves normally".into(),
                severity: LinkSafetyLevel::Safe,
            },
        })
    } else if parsed.status == 3 {
        Some(AliDnsOutcome {
            resolved: false,
            item: LinkCheckItem {
                label_zh: "阿里 DNS 解析".into(),
                label_en: "AliDNS Resolution".into(),
                detail_zh: "域名不存在或已失效（NXDOMAIN）".into(),
                detail_en: "Domain does not exist (NXDOMAIN)".into(),
                severity: LinkSafetyLevel::Caution,
            },
        })
    } else {
        None
    }
}

fn check_cloudflare_security_dns(host: &str) -> Option<LinkCheckItem> {
    let url = Url::parse(&format!(
        "https://security.cloudflare-dns.com/dns-query?name={host}&type=A"
    ))
    .ok()?;
    let (status, bytes) = HttpBody::request_bytes(
        "GET",
        &url,
        &[("Accept", "application/dns-json")],
        None,
        2400,
        16_384,
    )
    .ok()?;
    if status != 200 {
        return None;
    }
    let parsed: DohResponse = serde_json::from_slice(&bytes).ok()?;
    let is_blocked = parsed
        .answer
        .iter()
        .any(|a| a.data == "0.0.0.0" || a.data == "::");
    if is_blocked {
        Some(LinkCheckItem {
            label_zh: "安全 DNS 拦截库".into(),
            label_en: "Security DNS Filter".into(),
            detail_zh: "已被安全 DNS（1.1.1.2）标记为恶意或钓鱼域名".into(),
            detail_en: "Blocked by Security DNS (1.1.1.2) as malware/phishing".into(),
            severity: LinkSafetyLevel::Dangerous,
        })
    } else if parsed.status == 0 {
        Some(LinkCheckItem {
            label_zh: "安全 DNS 拦截库".into(),
            label_en: "Security DNS Filter".into(),
            detail_zh: "未命中恶意/钓鱼拦截库".into(),
            detail_en: "Clean in Security DNS malware/phishing filter".into(),
            severity: LinkSafetyLevel::Safe,
        })
    } else {
        None
    }
}

#[derive(Deserialize)]
struct UrlhausResponse {
    #[serde(default)]
    query_status: String,
    #[serde(default)]
    threat: Option<String>,
}

fn check_urlhaus(raw_url: &str) -> Option<LinkCheckItem> {
    let api = Url::parse("https://urlhaus-api.abuse.ch/v1/url/").ok()?;
    let encoded: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("url", raw_url)
        .finish();
    let (status, bytes) = HttpBody::request_bytes(
        "POST",
        &api,
        &[("Content-Type", "application/x-www-form-urlencoded")],
        Some(encoded.as_bytes()),
        2600,
        16_384,
    )
    .ok()?;
    if status != 200 {
        return None;
    }
    let parsed: UrlhausResponse = serde_json::from_slice(&bytes).ok()?;
    match parsed.query_status.as_str() {
        "ok" => {
            let threat = parsed.threat.unwrap_or_else(|| "malware".into());
            Some(LinkCheckItem {
                label_zh: "URLhaus 威胁情报".into(),
                label_en: "URLhaus Threat Intel".into(),
                detail_zh: format!("命中恶意网址黑名单（类型：{threat}）"),
                detail_en: format!("Listed in URLhaus malware database ({threat})"),
                severity: LinkSafetyLevel::Dangerous,
            })
        }
        "no_results" => Some(LinkCheckItem {
            label_zh: "URLhaus 威胁情报".into(),
            label_en: "URLhaus Threat Intel".into(),
            detail_zh: "未命中已知恶意网址库".into(),
            detail_en: "Not listed in URLhaus malware database".into(),
            severity: LinkSafetyLevel::Safe,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_heuristics_classify_safe_caution_and_dangerous() {
        let safe_url = Url::parse("https://github.com/GEORGEWWWU/iMail").unwrap();
        let safe_items = run_local_heuristics(&safe_url, "github.com");
        assert_eq!(
            safe_items.iter().map(|i| i.severity).max(),
            Some(LinkSafetyLevel::Safe)
        );

        let http_url = Url::parse("http://example.com/page").unwrap();
        let http_items = run_local_heuristics(&http_url, "example.com");
        assert_eq!(
            http_items.iter().map(|i| i.severity).max(),
            Some(LinkSafetyLevel::Caution)
        );

        let spoof_url = Url::parse("https://paypal.com@evil.example/login").unwrap();
        let spoof_items = run_local_heuristics(&spoof_url, "evil.example");
        assert_eq!(
            spoof_items.iter().map(|i| i.severity).max(),
            Some(LinkSafetyLevel::Dangerous)
        );

        let exe_url = Url::parse("https://cdn.example.com/setup.exe").unwrap();
        let exe_items = run_local_heuristics(&exe_url, "cdn.example.com");
        assert_eq!(
            exe_items.iter().map(|i| i.severity).max(),
            Some(LinkSafetyLevel::Dangerous)
        );
    }
}
