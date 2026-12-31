use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rcgen::{CertificateParams, KeyPair, PKCS_ECDSA_P256_SHA256};
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

#[path = "../src/provider.rs"]
mod provider;

static TEST_LOCK: Mutex<()> = Mutex::new(());

struct TestCertificate {
    _directory: tempfile::TempDir,
    certificate: PathBuf,
    key: PathBuf,
    der: CertificateDer<'static>,
}

impl TestCertificate {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let key_pair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let params = CertificateParams::new(vec!["localhost".to_string()]).unwrap();
        let certified = params.self_signed(&key_pair).unwrap();
        let certificate = directory.path().join("certificate.pem");
        let key = directory.path().join("key.pem");
        fs::write(&certificate, certified.pem()).unwrap();
        fs::write(&key, key_pair.serialize_pem()).unwrap();
        let der = certified.der().clone();
        Self {
            _directory: directory,
            certificate,
            key,
            der,
        }
    }
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn start_proxy(certificate: &TestCertificate, upstream: SocketAddr) -> (ChildGuard, u16) {
    let port = free_port();
    let child = Command::new(env!("CARGO_BIN_EXE_reverseproxy"))
        .arg("--port")
        .arg(port.to_string())
        .arg("--certificate")
        .arg(&certificate.certificate)
        .arg("--key")
        .arg(&certificate.key)
        .arg("--upstream")
        .arg(upstream.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    (ChildGuard(child), port)
}

fn connect_when_ready(port: u16) -> TcpStream {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(stream) => {
                stream
                    .set_read_timeout(Some(Duration::from_secs(30)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(30)))
                    .unwrap();
                return stream;
            }
            Err(error) if Instant::now() < deadline => {
                let _ = error;
                thread::sleep(Duration::from_millis(50));
            }
            Err(error) => panic!("proxy did not start: {error}"),
        }
    }
}

fn client_config(root: CertificateDer<'static>) -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.add(root).unwrap();
    let config = ClientConfig::builder_with_provider(Arc::new(provider::provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(config)
}

fn tls_client(
    stream: TcpStream,
    root: CertificateDer<'static>,
    hostname: &str,
) -> StreamOwned<ClientConnection, TcpStream> {
    let name = ServerName::try_from(hostname).unwrap().to_owned();
    let connection = ClientConnection::new(client_config(root), name).unwrap();
    StreamOwned::new(connection, stream)
}

fn upstream_server(
    request: Vec<u8>,
    response: Vec<u8>,
) -> (SocketAddr, thread::JoinHandle<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let mut received = vec![0; request.len()];
        stream.read_exact(&mut received).unwrap();
        assert_eq!(received, request);
        stream.write_all(&response).unwrap();
        received
    });
    (address, handle)
}

#[test]
fn forwards_tls_bytes_to_plain_http() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let certificate = TestCertificate::new();
    let request = b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n".to_vec();
    let response =
        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello".to_vec();
    let (upstream, server) = upstream_server(request.clone(), response.clone());
    let (_proxy, port) = start_proxy(&certificate, upstream);
    let stream = connect_when_ready(port);
    let mut tls = tls_client(stream, certificate.der.clone(), "localhost");
    tls.write_all(&request).unwrap();
    assert_eq!(
        tls.conn.protocol_version(),
        Some(rustls::ProtocolVersion::TLSv1_3)
    );
    tls.get_ref()
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut received = Vec::new();
    tls.read_to_end(&mut received).unwrap();
    assert!(received
        .windows(response.len())
        .any(|window| window == response));
    assert_eq!(server.join().unwrap(), request);
}

#[test]
fn rejects_a_wrong_tls_hostname() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let certificate = TestCertificate::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let upstream = listener.local_addr().unwrap();
    let (_proxy, port) = start_proxy(&certificate, upstream);
    let stream = connect_when_ready(port);
    let mut tls = tls_client(stream, certificate.der.clone(), "wrong.example");
    let mut byte = [0u8; 1];
    let error = tls.read(&mut byte).unwrap_err();
    assert!(
        !matches!(
            error.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        ),
        "hostname check timed out instead of failing: {error}"
    );
    assert!(
        error.to_string().to_lowercase().contains("certificate"),
        "{error}"
    );
    drop(listener);
}

#[test]
fn upstream_refusal_closes_the_tls_connection() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let certificate = TestCertificate::new();
    let upstream = SocketAddr::from(([127, 0, 0, 1], free_port()));
    let (_proxy, port) = start_proxy(&certificate, upstream);
    let stream = connect_when_ready(port);
    let mut tls = tls_client(stream, certificate.der.clone(), "localhost");
    let mut byte = [0u8; 1];
    let error = tls.read(&mut byte).unwrap_err();
    assert!(
        !matches!(
            error.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        ),
        "upstream refusal timed out instead of closing: {error}"
    );
}

#[test]
fn missing_certificate_fails_before_listening() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("missing.pem");
    let output = Command::new(env!("CARGO_BIN_EXE_reverseproxy"))
        .arg("--port")
        .arg(free_port().to_string())
        .arg("--certificate")
        .arg(&missing)
        .arg("--key")
        .arg(&missing)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("cannot open certificate"), "{error}");
}
