//! TLS para los drivers que aceptan una conexión ya abierta. El nombre que se verifica es el del
//! servidor real, aunque la conexión pase por un túnel en `127.0.0.1`.

use std::sync::Arc;

use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error as TlsError, RootCertStore,
    SignatureScheme,
    client::{
        WebPkiServerVerifier,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime, pem::PemObject},
};
use tokio::net::TcpStream;
use tokio_rustls::{TlsConnector, client::TlsStream};

use crate::{
    Error, Result, Server, TlsMode,
    conn::{client_identity, file},
    describe_tls,
};

fn other(text: impl Into<String>) -> Error {
    Error::Other(text.into())
}

/// Relaja la verificación según el modo. Las firmas se comprueban siempre.
#[derive(Debug)]
struct Verifier {
    inner: Arc<WebPkiServerVerifier>,
    mode: TlsMode,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, TlsError> {
        let found = self.inner.verify_server_cert(cert, chain, name, ocsp, now);
        match (&found, self.mode) {
            (Err(_), TlsMode::Preferred | TlsMode::Required) => Ok(ServerCertVerified::assertion()),
            // El nombre se comprueba al final: si solo falla eso, la cadena y la fecha están bien.
            (
                Err(TlsError::InvalidCertificate(
                    CertificateError::NotValidForName
                    | CertificateError::NotValidForNameContext { .. },
                )),
                TlsMode::VerifyCa,
            ) => Ok(ServerCertVerified::assertion()),
            _ => found,
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        self.inner.verify_tls12_signature(message, cert, signed)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        self.inner.verify_tls13_signature(message, cert, signed)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

fn config(server: &Server) -> Result<ClientConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut roots = RootCertStore::empty();
    match file(&server.tls.ca) {
        Some(path) => {
            let certs = CertificateDer::pem_file_iter(path)
                .map_err(|e| other(format!("No se pudo leer la CA: {e}")))?;
            for cert in certs {
                let cert = cert.map_err(|e| other(format!("No se pudo leer la CA: {e}")))?;
                roots
                    .add(cert)
                    .map_err(|e| other(format!("La CA no es válida: {e}")))?;
            }
        }
        None => {
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        }
    }
    let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .build()
        .map_err(|e| other(format!("No hay certificados de confianza: {e}")))?;
    let builder = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| other(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Verifier {
            inner,
            mode: server.tls.mode,
        }));
    Ok(match client_identity(server)? {
        None => builder.with_no_client_auth(),
        Some((cert, key)) => {
            let bad = |e: &dyn std::fmt::Display| other(format!("Tu certificado no sirve: {e}"));
            let chain = CertificateDer::pem_file_iter(cert)
                .and_then(Iterator::collect::<std::result::Result<Vec<_>, _>>)
                .map_err(|e| bad(&e))?;
            let key = PrivateKeyDer::from_pem_file(key).map_err(|e| bad(&e))?;
            builder
                .with_client_auth_cert(chain, key)
                .map_err(|e| bad(&e))?
        }
    })
}

pub(crate) async fn wrap(server: &Server, tcp: TcpStream) -> Result<TlsStream<TcpStream>> {
    let name = ServerName::try_from(server.host.clone())
        .map_err(|_| other("El nombre del servidor no es válido."))?;
    let connector = TlsConnector::from(Arc::new(config(server)?));
    let error = |e: std::io::Error| other(describe_tls(&e.to_string()));
    connector.connect(name, tcp).await.map_err(error)
}
