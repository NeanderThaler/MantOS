use crate::http::{Connection, Error, Result, Url};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::time_provider::TimeProvider;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::fs;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

const ROOT_STORE_ENV: &str = "MANTOS_FETCH_ROOT_STORE";
#[cfg(not(target_os = "mantos"))]
const NOW_ENV: &str = "MANTOS_FETCH_NOW";
const ROOT_STORE_LIMIT: usize = 1024 * 1024;

#[derive(Debug)]
struct UtcClock;

impl TimeProvider for UtcClock {
    fn current_time(&self) -> Option<UnixTime> {
        current_utc().map(|seconds| UnixTime::since_unix_epoch(Duration::from_secs(seconds)))
    }
}

#[cfg(target_os = "mantos")]
fn current_utc() -> Option<u64> {
    mantos_sdk::date().filter(|seconds| *seconds != 0)
}

#[cfg(not(target_os = "mantos"))]
fn current_utc() -> Option<u64> {
    std::env::var(NOW_ENV)
        .ok()?
        .parse()
        .ok()
        .filter(|seconds| *seconds != 0)
}

#[cfg(target_os = "mantos")]
#[no_mangle]
unsafe extern "Rust" fn __getrandom_v03_custom(
    dest: *mut u8,
    len: usize,
) -> core::result::Result<(), getrandom::Error> {
    unsafe { core::ptr::write_bytes(dest, 0, len) };
    let output = unsafe { core::slice::from_raw_parts_mut(dest, len) };
    for part in output.chunks_mut(256) {
        if !mantos_sdk::secure_random(part) {
            return Err(getrandom::Error::UNSUPPORTED);
        }
    }
    Ok(())
}

#[cfg(target_os = "mantos")]
fn ensure_random() -> Result<()> {
    let mut bytes = [0u8; 32];
    if mantos_sdk::secure_random(&mut bytes) {
        Ok(())
    } else {
        Err(Error::new("HTTPS hardware randomness is unavailable"))
    }
}

#[cfg(not(target_os = "mantos"))]
fn ensure_random() -> Result<()> {
    Ok(())
}

fn root_store() -> Result<RootCertStore> {
    let path = std::env::var(ROOT_STORE_ENV).map_err(|_| {
        Error::new("HTTPS trust store is not configured; set MANTOS_FETCH_ROOT_STORE")
    })?;
    if path.is_empty() {
        return Err(Error::new("HTTPS trust store path is empty"));
    }
    let mut bytes = Vec::new();
    fs::File::open(&path)
        .and_then(|file| {
            file.take(ROOT_STORE_LIMIT as u64 + 1)
                .read_to_end(&mut bytes)
        })
        .map_err(|error| {
            Error::context(
                "could not read HTTPS trust store",
                format!("{path}: {error}"),
            )
        })?;
    if bytes.len() > ROOT_STORE_LIMIT {
        return Err(Error::new("HTTPS trust store is too large"));
    }
    let mut roots = RootCertStore::empty();
    let mut count = 0;
    if bytes
        .windows(b"-----BEGIN".len())
        .any(|window| window == b"-----BEGIN")
    {
        let certificates = rustls_pemfile::certs(&mut &bytes[..])
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| Error::context("invalid HTTPS trust store", error.to_string()))?;
        for certificate in certificates {
            roots
                .add(certificate)
                .map_err(|error| Error::context("invalid HTTPS trust anchor", error.to_string()))?;
            count += 1;
        }
    } else {
        roots
            .add(CertificateDer::from(bytes))
            .map_err(|error| Error::context("invalid HTTPS trust anchor", error.to_string()))?;
        count = 1;
    }
    if count == 0 {
        return Err(Error::new("HTTPS trust store contains no certificates"));
    }
    Ok(roots)
}

pub fn config() -> Result<Arc<ClientConfig>> {
    ensure_random()?;
    if current_utc().is_none() {
        return Err(Error::new("HTTPS UTC time is unavailable"));
    }
    let roots = root_store()?;
    let mut provider = rustls_pure::provider();
    provider
        .kx_groups
        .retain(|group| group.name() == rustls::NamedGroup::X25519);
    provider
        .cipher_suites
        .retain(|suite| suite.suite() == rustls::CipherSuite::TLS13_AES_128_GCM_SHA256);
    let provider = Arc::new(provider);
    let config = ClientConfig::builder_with_details(provider, Arc::new(UtcClock))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| Error::context("cannot configure HTTPS TLS 1.3", error.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

pub struct TlsConnection(StreamOwned<ClientConnection, TcpStream>);

impl Connection for TlsConnection {
    fn read(&mut self, output: &mut [u8]) -> Result<usize> {
        match self.0.read(output) {
            Err(error)
                if error.kind() == io::ErrorKind::UnexpectedEof
                    && error.to_string().contains("close_notify") =>
            {
                Ok(0)
            }
            result => result.map_err(io_error),
        }
    }

    fn write_all(&mut self, input: &[u8]) -> Result<()> {
        self.0.write_all(input).map_err(io_error)
    }

    fn flush(&mut self) -> Result<()> {
        self.0.flush().map_err(io_error)
    }
}

pub fn wrap(tcp: TcpStream, url: &Url, config: Arc<ClientConfig>) -> Result<TlsConnection> {
    let server_name = ServerName::try_from(url.connect_host().to_string())
        .map_err(|_| Error::new("invalid HTTPS certificate hostname or IP address"))?;
    let connection = ClientConnection::new(config, server_name)
        .map_err(|error| Error::context("cannot create HTTPS TLS client", error.to_string()))?;
    Ok(TlsConnection(StreamOwned::new(connection, tcp)))
}

fn io_error(error: io::Error) -> Error {
    let text = error.to_string();
    let rustls_error = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>());
    let message = match rustls_error {
        Some(rustls::Error::InvalidCertificate(certificate)) => {
            use rustls::CertificateError;
            match certificate {
                CertificateError::Expired
                | CertificateError::ExpiredContext { .. }
                | CertificateError::NotValidYet
                | CertificateError::NotValidYetContext { .. } => {
                    "HTTPS certificate validity time failed"
                }
                _ => "HTTPS certificate verification failed",
            }
        }
        Some(rustls::Error::FailedToGetCurrentTime) => "HTTPS UTC time is unavailable",
        Some(rustls::Error::FailedToGetRandomBytes) => "HTTPS hardware randomness is unavailable",
        _ if text.contains("certificate") || text.contains("Certificate") => {
            if text.contains("expired")
                || text.contains("NotValidYet")
                || text.contains("not valid")
            {
                "HTTPS certificate validity time failed"
            } else {
                "HTTPS certificate verification failed"
            }
        }
        _ if text.contains("random") || text.contains("getrandom") => {
            "HTTPS hardware randomness is unavailable"
        }
        _ if matches!(
            error.kind(),
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
        ) =>
        {
            "HTTPS connection timed out"
        }
        _ => "HTTPS TLS connection failed",
    };
    Error::context(message, text)
}
