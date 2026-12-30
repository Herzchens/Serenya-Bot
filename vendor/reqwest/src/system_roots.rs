//! The roots of the system, read as far as they are needed.
//!
//! A system keeps its roots twice: in one file, and in a directory with a file
//! for each. Reading both took most of the time a client needs to be built, and
//! on nearly every system the directory adds nothing. Here the directory is read
//! once, by the first certificate that the file cannot vouch for, so what is
//! trusted stays the same.

use std::ffi::OsString;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{pem::PemObject, CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, Error, RootCertStore, SignatureScheme};

type Everything = dyn Fn() -> Result<Arc<dyn ServerCertVerifier>, Error> + Send + Sync;

pub(crate) struct SystemRoots {
    bundle: Arc<WebPkiServerVerifier>,
    load_everything: Box<Everything>,
    everything: OnceLock<Result<Arc<dyn ServerCertVerifier>, Error>>,
}

impl std::fmt::Debug for SystemRoots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SystemRoots")
            .field("read_everything", &self.everything.get().is_some())
            .finish_non_exhaustive()
    }
}

/// The verifier for the roots of this system.
pub(crate) fn verifier(
    provider: Arc<CryptoProvider>,
) -> Result<Arc<dyn ServerCertVerifier>, Error> {
    if !names_places(|name| std::env::var_os(name)) {
        if let Some(file) = openssl_probe::probe().cert_file {
            let all = provider.clone();
            let load = move || everything(all.clone());
            if let Some(roots) = SystemRoots::new(&file, &provider, Box::new(load)) {
                return Ok(Arc::new(roots));
            }
        }
    }
    everything(provider)
}

/// Whether somebody named the places to read, who wants no others read. That holds
/// for a list of directories and for a place that does not exist, both of which
/// `openssl_probe` passes over.
fn names_places(variable: impl Fn(&str) -> Option<OsString>) -> bool {
    ["SSL_CERT_FILE", "SSL_CERT_DIR"]
        .into_iter()
        .any(|name| variable(name).is_some())
}

fn everything(provider: Arc<CryptoProvider>) -> Result<Arc<dyn ServerCertVerifier>, Error> {
    Ok(Arc::new(rustls_platform_verifier::Verifier::new(provider)?))
}

impl SystemRoots {
    /// `None` if the file holds no root. The platform verifier, which is used
    /// then, reports what is wrong with it.
    fn new(file: &Path, provider: &Arc<CryptoProvider>, load: Box<Everything>) -> Option<Self> {
        let certificates = CertificateDer::pem_file_iter(file).ok()?;
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(certificates.filter_map(Result::ok));
        let bundle = WebPkiServerVerifier::builder_with_provider(roots.into(), provider.clone())
            .build()
            .ok()?;
        Some(Self {
            bundle,
            load_everything: load,
            everything: OnceLock::new(),
        })
    }
}

impl ServerCertVerifier for SystemRoots {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let known = self.bundle.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        );
        if known.is_ok() {
            return known;
        }
        // Whatever the reason: another root may lead to the same certificate.
        self.everything
            .get_or_init(|| (self.load_everything)())
            .as_ref()
            .map_err(Error::clone)?
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.bundle.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.bundle.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.bundle.supported_verify_schemes()
    }
}

#[cfg(all(test, feature = "rustls"))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    const TESTS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/system_roots");

    fn path(name: &str) -> std::path::PathBuf {
        Path::new(TESTS).join(name)
    }

    /// The roots of `file`, and those of `rest` once they are needed.
    fn roots(file: &str, rest: &'static str) -> (SystemRoots, Arc<AtomicUsize>) {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let (reads, all) = (Arc::new(AtomicUsize::new(0)), provider.clone());
        let counted = reads.clone();
        let load = move || {
            counted.fetch_add(1, Ordering::Relaxed);
            let more = SystemRoots::new(&path(rest), &all, Box::new(|| unreachable!()));
            Ok(more.unwrap().bundle as Arc<dyn ServerCertVerifier>)
        };
        let roots = SystemRoots::new(&path(file), &provider, Box::new(load)).unwrap();
        (roots, reads)
    }

    /// `leaf-of-a.pem` is for `a.test`, issued by the root in `a.pem`.
    fn check(roots: &SystemRoots, name: &'static str) -> Result<ServerCertVerified, Error> {
        let leaf = CertificateDer::from_pem_file(path("leaf-of-a.pem")).unwrap();
        // 2030, when all of them are valid.
        let now = UnixTime::since_unix_epoch(Duration::from_secs(1_900_000_000));
        roots.verify_server_cert(&leaf, &[], &name.try_into().unwrap(), &[], now)
    }

    #[test]
    fn the_directory_is_left_alone_while_the_file_is_enough() {
        let (roots, reads) = roots("a.pem", "b.pem");
        check(&roots, "a.test").unwrap();
        check(&roots, "a.test").unwrap();
        assert_eq!(reads.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_root_that_is_only_in_the_directory_is_trusted() {
        let (roots, reads) = roots("b.pem", "a.pem");
        check(&roots, "a.test").unwrap();
        check(&roots, "a.test").unwrap();
        assert_eq!(reads.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_certificate_nobody_vouches_for_is_refused() {
        let (roots, _) = roots("b.pem", "b.pem");
        let error = check(&roots, "a.test").unwrap_err();
        assert_eq!(
            error,
            Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer)
        );
    }

    #[test]
    fn a_certificate_for_another_name_is_refused() {
        let (roots, _) = roots("a.pem", "a.pem");
        let error = check(&roots, "b.test").unwrap_err();
        assert!(matches!(error, Error::InvalidCertificate(_)), "{error}");
    }

    #[test]
    fn places_that_somebody_named_are_the_only_ones_read() {
        assert!(!names_places(|_| None));
        for (variable, value) in [
            ("SSL_CERT_FILE", "/missing.pem"),
            ("SSL_CERT_DIR", "/roots-a:/roots-b"),
        ] {
            assert!(names_places(|name| (name == variable).then(|| value.into())));
        }
    }

    #[test]
    fn a_file_without_roots_is_not_used() {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        for name in ["none.pem", "missing.pem"] {
            assert!(
                SystemRoots::new(&path(name), &provider, Box::new(|| unreachable!())).is_none()
            );
        }
    }
}
