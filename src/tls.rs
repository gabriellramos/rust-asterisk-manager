use crate::AmiError;
use std::io::{Error, ErrorKind};
use std::sync::Arc;
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tokio_rustls::TlsConnector;

/// How to check the server in a TLS connection. Needs the `tls` feature.
///
/// The certificate is always verified: it must be valid, issued by a trusted
/// authority, and for the name of the server.
///
/// Asterisk serves AMI over TLS when `tlsenable` is on in `manager.conf`,
/// usually on port 5039. The certificates of its `ast_tls_cert` script do not
/// work here, because they do not have the name of the server in a
/// `subjectAltName`. The README shows how to create one that does.
///
/// ```rust,no_run
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// use asterisk_manager::{Manager, ManagerOptions, TlsOptions};
///
/// let tls = TlsOptions::with_ca_pem(std::fs::read("ca.crt")?)?;
/// let mut manager = Manager::new().with_tls(tls);
/// manager
///     .connect_and_login(ManagerOptions {
///         host: "pbx.example.com".to_string(),
///         port: 5039,
///         username: "admin".to_string(),
///         password: "secret".to_string(),
///         events: true,
///     })
///     .await?;
/// # Ok(())
/// # }
/// ```
///
/// For automatic reconnection, see
/// [`ResilientBuilder::tls`](crate::resilient::ResilientBuilder::tls).
#[derive(Debug, Clone)]
pub struct TlsOptions {
    config: Arc<ClientConfig>,
    server_name: Option<ServerName<'static>>,
}

impl TlsOptions {
    /// Trusts only the authorities in `pem`, which can have several certificates.
    pub fn with_ca_pem(pem: impl AsRef<[u8]>) -> Result<Self, AmiError> {
        let mut roots = RootCertStore::empty();
        for certificate in CertificateDer::pem_slice_iter(pem.as_ref()) {
            roots.add(certificate.map_err(invalid)?).map_err(invalid)?;
        }
        if roots.is_empty() {
            return Err(invalid("there is no certificate in the PEM data"));
        }
        Self::new(roots)
    }

    /// Trusts the authorities that the operating system trusts.
    pub fn with_system_roots() -> Result<Self, AmiError> {
        let mut roots = RootCertStore::empty();
        let system = rustls_native_certs::load_native_certs();
        roots.add_parsable_certificates(system.certs);
        if roots.is_empty() {
            return Err(invalid(format!(
                "no trusted certificate found in the system: {:?}",
                system.errors
            )));
        }
        Self::new(roots)
    }

    /// Sets the name that the certificate must have. By default, it is the host
    /// of the connection.
    ///
    /// Use it when connecting to an address that is not in the certificate.
    pub fn server_name(mut self, name: impl Into<String>) -> Result<Self, AmiError> {
        self.server_name = Some(ServerName::try_from(name.into()).map_err(invalid)?);
        Ok(self)
    }

    fn new(roots: RootCertStore) -> Result<Self, AmiError> {
        let config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(invalid)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self {
            config: Arc::new(config),
            server_name: None,
        })
    }

    pub(crate) async fn handshake(
        &self,
        stream: TcpStream,
        host: &str,
    ) -> Result<TlsStream<TcpStream>, AmiError> {
        let server_name = match &self.server_name {
            Some(name) => name.clone(),
            None => ServerName::try_from(host.to_string()).map_err(invalid)?,
        };
        let connector = TlsConnector::from(self.config.clone());
        Ok(connector.connect(server_name, stream).await?)
    }
}

fn invalid(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> AmiError {
    AmiError::Io(Error::new(ErrorKind::InvalidInput, error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Manager, ManagerOptions};
    use std::future::Future;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    #[test]
    fn test_invalid_options_are_refused() {
        for pem in [
            "",
            "not a certificate",
            "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
        ] {
            assert!(TlsOptions::with_ca_pem(pem).is_err(), "accepted {pem:?}");
        }
        let options = TlsOptions::new(RootCertStore::empty()).unwrap();
        assert!(options.clone().server_name("not a name").is_err());
        assert!(options.clone().server_name("10.0.0.1").is_ok());
        assert!(options.server_name("pbx.example.com").is_ok());
    }

    /// Whether the connection made by `connect` starts with a TLS handshake.
    async fn uses_tls<F: Future>(connect: impl FnOnce(ManagerOptions) -> F) -> bool {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let options = ManagerOptions {
            host: "127.0.0.1".to_string(),
            port: listener.local_addr().unwrap().port(),
            username: "test".to_string(),
            password: "test".to_string(),
            events: true,
        };
        let first_byte = async {
            let (mut client, _) = listener.accept().await.unwrap();
            client.read_u8().await.unwrap()
        };
        const HANDSHAKE: u8 = 0x16;
        tokio::select! {
            byte = first_byte => byte == HANDSHAKE,
            _ = async {
                let _result = connect(options).await;
                std::future::pending::<()>().await
            } => unreachable!(),
        }
    }

    #[tokio::test]
    async fn test_every_clone_uses_tls() {
        let tls = TlsOptions::new(RootCertStore::empty()).unwrap();
        let manager = Manager::new();
        let before = manager.clone();
        let manager = manager.with_tls(tls);
        let after = manager.clone();

        for mut clone in [after, before] {
            let connect = |options| async move { clone.connect_and_login(options).await };
            assert!(uses_tls(connect).await);
        }
    }

    #[tokio::test]
    async fn test_watchdog_started_before_uses_tls() {
        let tls = TlsOptions::new(RootCertStore::empty()).unwrap();
        let manager = Manager::new();
        let connect = |options| async move {
            let watchdog = manager.start_watchdog_with_interval(options, 1).await;
            watchdog.unwrap();
            manager.with_tls(tls)
        };
        assert!(uses_tls(connect).await);
    }
}
