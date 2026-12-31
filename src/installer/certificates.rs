use std::error::Error;
use std::sync::{Arc, LazyLock};

use rustls::CertificateError;

static TRUST: LazyLock<Trust> =
    LazyLock::new(|| Trust::new(rustls_native_certs::load_native_certs()));

pub fn tls_config() -> Arc<rustls::ClientConfig> {
    Arc::clone(&TRUST.tls)
}

pub fn refusal(error: &ureq::Transport) -> Option<String> {
    TRUST.refusal(error)
}

struct Trust {
    tls: Arc<rustls::ClientConfig>,
    unread: Vec<String>,
}

impl Trust {
    fn new(system: rustls_native_certs::CertificateResult) -> Self {
        let mut roots = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let (_, unusable) = roots.add_parsable_certificates(system.certs);
        let mut unread: Vec<String> = system.errors.iter().map(ToString::to_string).collect();
        if unusable > 0 {
            unread.push(format!(
                "{unusable} certificates have an unsupported format"
            ));
        }
        Self {
            tls: Arc::new(
                rustls::ClientConfig::builder()
                    .with_root_certificates(roots)
                    .with_no_client_auth(),
            ),
            unread,
        }
    }

    fn refusal(&self, error: &ureq::Transport) -> Option<String> {
        let source = error.source()?.downcast_ref::<std::io::Error>()?;
        let rustls::Error::InvalidCertificate(cause) = source.get_ref()?.downcast_ref()? else {
            return None;
        };
        let reason = match cause {
            CertificateError::UnknownIssuer => {
                "its security certificate comes from an issuer this computer does not trust. \
                 An antivirus program or company network that inspects secure traffic can cause this"
                    .to_string()
            }
            CertificateError::Expired
            | CertificateError::ExpiredContext { .. }
            | CertificateError::NotValidYet
            | CertificateError::NotValidYetContext { .. } => {
                "its security certificate is out of date, or this computer's clock is wrong"
                    .to_string()
            }
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
                "its security certificate belongs to another site".to_string()
            }
            other => format!("its security certificate was refused: {other}"),
        };
        Some(if self.unread.is_empty() {
            reason
        } else {
            format!(
                "{reason}. Not all of this computer's certificates could be read: {}",
                self.unread.join("; ")
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    use rcgen::{CertificateParams, IsCa, Issuer, KeyPair};
    use rustls_native_certs::{load_certs_from_paths, CertificateResult};

    fn visit(trust: &Trust, issuer: &Issuer<'_, KeyPair>, site: CertificateParams) -> String {
        let key = KeyPair::generate().unwrap();
        let chain = vec![site.signed_by(&key, issuer).unwrap().der().clone()];
        let key = rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap();
        let config = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("https://{}/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            let session = rustls::ServerConnection::new(Arc::new(config)).unwrap();
            let mut stream = rustls::StreamOwned::new(session, socket);
            if stream.read(&mut [0; 1024]).is_ok() {
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
            }
        });
        let agent = ureq::AgentBuilder::new()
            .tls_config(Arc::clone(&trust.tls))
            .build();
        match agent.get(&url).call() {
            Ok(response) => response.into_string().unwrap(),
            Err(ureq::Error::Transport(error)) => trust.refusal(&error).unwrap(),
            Err(error) => panic!("{error}"),
        }
    }

    #[test]
    fn a_root_from_the_systems_store_is_trusted_and_certificates_are_still_checked() {
        let site = |host: &str| CertificateParams::new([host.to_string()]).unwrap();
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let key = KeyPair::generate().unwrap();
        let root = params.self_signed(&key).unwrap().der().clone();
        let issuer = Issuer::new(params, key);

        let mut store = CertificateResult::default();
        store.certs.push(root);
        let trust = Trust::new(store);
        assert_eq!(visit(&trust, &issuer, site("127.0.0.1")), "ok");
        assert!(visit(&trust, &issuer, site("127.0.0.2")).contains("belongs to another site"));
        let mut expired = site("127.0.0.1");
        expired.not_after = rcgen::date_time_ymd(2020, 1, 1);
        assert!(visit(&trust, &issuer, expired).contains("out of date"));

        let unread = Trust::new(load_certs_from_paths(Some("no/such/store".as_ref()), None));
        let refused = visit(&unread, &issuer, site("127.0.0.1"));
        assert!(refused.contains("does not trust"), "{refused}");
        assert!(refused.contains("no/such/store"), "{refused}");
    }
}
