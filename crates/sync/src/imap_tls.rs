use std::{fmt::Debug, pin::Pin, sync::OnceLock};

use anyhow::{Context, Result};
use openssl::{
    error::ErrorStack,
    ssl::{SslConnector, SslMethod, SslVersion},
    x509::{X509, store::X509StoreBuilder},
};
use rustls::pki_types::ServerName;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
};

pub(crate) trait ImapTransport: AsyncRead + AsyncWrite + Unpin + Send + Debug {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + Debug> ImapTransport for T {}

pub(crate) async fn connect(
    host: &str,
    port: u16,
    tcp: TcpStream,
) -> Result<Box<dyn ImapTransport>> {
    if is_china_mobile_imaps(host, port) {
        let connector = china_mobile_connector()?;
        let ssl = connector
            .configure()?
            .into_ssl(host.trim_end_matches('.'))?;
        let mut stream = tokio_openssl::SslStream::new(ssl, tcp)?;
        Pin::new(&mut stream)
            .connect()
            .await
            .with_context(|| format!("139 邮箱 TLS 握手失败（{host}:{port}）"))?;
        return Ok(Box::new(stream));
    }

    let server_name = ServerName::try_from(host.to_owned())
        .with_context(|| format!("Invalid IMAP hostname: {host}"))?;
    let stream = super::build_tls_connector()?
        .connect(server_name, tcp)
        .await?;
    Ok(Box::new(stream))
}

fn is_china_mobile_imaps(host: &str, port: u16) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    port == 993
        && ["imap.139.com", "imap.10086.cn"]
            .iter()
            .any(|official| host.eq_ignore_ascii_case(official))
}

fn china_mobile_connector() -> Result<&'static SslConnector, ErrorStack> {
    static CONNECTOR: OnceLock<Result<SslConnector, ErrorStack>> = OnceLock::new();
    CONNECTOR
        .get_or_init(|| {
            let mut connector = SslConnector::builder(SslMethod::tls_client())?;
            connector.set_min_proto_version(Some(SslVersion::TLS1_2))?;
            // 139 currently needs RSA key exchange in TLS 1.2. Keep modern suites first.
            connector.set_cipher_list("ECDHE+AESGCM:AES128-GCM-SHA256:AES256-GCM-SHA384")?;

            let mut roots = X509StoreBuilder::new()?;
            for cert in webpki_root_certs::TLS_SERVER_ROOT_CERTS {
                roots.add_cert(X509::from_der(cert.as_ref())?)?;
            }
            connector.set_cert_store(roots.build());
            Ok(connector.build())
        })
        .as_ref()
        .map_err(Clone::clone)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rsa_key_exchange_is_scoped_to_official_139_imaps_endpoints() {
        assert!(is_china_mobile_imaps("IMAP.139.COM.", 993));
        assert!(is_china_mobile_imaps("imap.10086.cn", 993));
        assert!(!is_china_mobile_imaps("imap.139.com", 143));
        assert!(!is_china_mobile_imaps("imap.139.com.example.net", 993));
        assert!(!is_china_mobile_imaps("imap.qq.com", 993));
        china_mobile_connector().unwrap();
    }

    #[tokio::test]
    #[ignore = "requires a live connection to 139 Mail"]
    async fn official_139_endpoints_complete_verified_tls_and_greet() {
        for host in ["imap.139.com", "imap.10086.cn"] {
            tokio::time::timeout(std::time::Duration::from_secs(15), async {
                let tcp = crate::proxy::connect_tcp(host, 993).await.unwrap();
                let stream = connect(host, 993, tcp).await.unwrap();
                let mut client = async_imap::Client::new(stream);
                crate::read_imap_greeting(&mut client).await.unwrap();
            })
            .await
            .unwrap_or_else(|err| panic!("{host}: {err}"));
        }
    }
}
