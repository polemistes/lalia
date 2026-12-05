// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! TLS for IMAP and SMTP: rustls with ring, trust roots from the OS and the
//! Mozilla list, and an optional pinned certificate for self-signed
//! servers.

use std::sync::{Arc, Mutex, OnceLock};

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use crate::{Error, ErrorKind, Result};

/// The ring provider. rustls 0.23.48 deprecates it in favour of aws-lc-rs
/// (for post-quantum key exchange), but aws-lc carries the OpenSSL licence,
/// which cannot be combined with the GPL. Revisit when ring gains
/// post-quantum groups or rustls offers another compatible provider.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn roots() -> Arc<RootCertStore> {
    static ROOTS: OnceLock<Arc<RootCertStore>> = OnceLock::new();
    ROOTS
        .get_or_init(|| {
            let mut store = RootCertStore::empty();
            store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            // The OS store adds roots that organizations install. Errors
            // reading it are not fatal: the Mozilla list is there.
            let native = rustls_native_certs::load_native_certs();
            for cert in native.certs {
                let _ = store.add(cert);
            }
            Arc::new(store)
        })
        .clone()
}

/// SHA-256 of a certificate, lower-case hex.
pub fn fingerprint(cert: &[u8]) -> String {
    hex::encode(Sha256::digest(cert))
}

/// Checks the server certificate: against the pin when one is set,
/// otherwise against the trust roots. Remembers the fingerprint of the
/// certificate it saw, so that an error can show it to the user.
#[derive(Debug)]
struct Verifier {
    webpki: Arc<WebPkiServerVerifier>,
    pin: Option<String>,
    provider: Arc<CryptoProvider>,
    seen: Arc<Mutex<Option<String>>>,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        let fp = fingerprint(end_entity);
        *self.seen.lock().expect("lock") = Some(fp.clone());
        match &self.pin {
            Some(pin) if *pin == fp => Ok(ServerCertVerified::assertion()),
            Some(_) => Err(rustls::Error::General(
                "the certificate does not match the pinned fingerprint".into(),
            )),
            None => {
                self.webpki
                    .verify_server_cert(end_entity, intermediates, server_name, ocsp, now)
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Start TLS on a connected socket.
pub async fn handshake(
    tcp: TcpStream,
    host: &str,
    pin: Option<&str>,
) -> Result<TlsStream<TcpStream>> {
    let provider = provider();
    let tls_err = |e: &dyn std::fmt::Display| Error::new(ErrorKind::Tls, format!("TLS: {e}"));
    let webpki = WebPkiServerVerifier::builder_with_provider(roots(), provider.clone())
        .build()
        .map_err(|e| tls_err(&e))?;
    let seen = Arc::new(Mutex::new(None));
    let verifier = Verifier {
        webpki,
        pin: pin.map(str::to_owned),
        provider: provider.clone(),
        seen: seen.clone(),
    };
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| tls_err(&e))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    let name = ServerName::try_from(host.trim_matches(['[', ']']).to_string())
        .map_err(|_| Error::invalid(format!("bad server name {host}")))?;
    TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
        .map_err(|e| {
            let mut msg = format!("TLS: {e}");
            if let Some(fp) = seen.lock().expect("lock").as_ref() {
                msg.push_str(&format!(" (server certificate SHA-256 {fp})"));
            }
            let kind = if e.kind() == std::io::ErrorKind::InvalidData {
                ErrorKind::Tls
            } else {
                ErrorKind::Network
            };
            Error::new(kind, msg)
        })
}
