use std::env;
use std::fs::File;
use std::io::{BufReader, Read};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use rustls::ServerConfig;

mod provider;
mod proxy;
use provider::provider;
use proxy::proxy_connection;

const DEFAULT_PORT: u16 = 443;
const DEFAULT_CERTIFICATE: &str = "/MantOS/conf/cert.pem";
const DEFAULT_KEY: &str = "/MantOS/conf/key.pem";
const DEFAULT_UPSTREAM: &str = "10.0.2.15:80";
const MAX_CERTIFICATE_BYTES: usize = 64 * 1024;
const MAX_KEY_BYTES: usize = 16 * 1024;
const MAX_CONNECTIONS: usize = 4;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const USAGE: &str =
    "usage: reverseproxy [--port PORT] [--certificate PEM] [--key PEM] [--upstream IP:PORT]";

struct Config {
    port: u16,
    certificate: PathBuf,
    key: PathBuf,
    upstream: SocketAddr,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            certificate: PathBuf::from(DEFAULT_CERTIFICATE),
            key: PathBuf::from(DEFAULT_KEY),
            upstream: DEFAULT_UPSTREAM.parse().expect("valid default upstream"),
        }
    }
}

impl Config {
    fn parse(arguments: impl IntoIterator<Item = String>) -> Result<Option<Self>, String> {
        let mut config = Self::default();
        let mut arguments = arguments.into_iter();
        while let Some(argument) = arguments.next() {
            match argument.as_str() {
                "--help" => return Ok(None),
                "--port" => {
                    let value = arguments.next().ok_or("--port needs a value")?;
                    config.port = value
                        .parse()
                        .map_err(|_| format!("invalid port: {value}"))?;
                }
                "--certificate" => {
                    config.certificate =
                        PathBuf::from(arguments.next().ok_or("--certificate needs a path")?);
                }
                "--key" => {
                    config.key = PathBuf::from(arguments.next().ok_or("--key needs a path")?);
                }
                "--upstream" => {
                    let value = arguments.next().ok_or("--upstream needs IP:PORT")?;
                    config.upstream = value
                        .parse()
                        .map_err(|_| format!("invalid upstream (expected IP:PORT): {value}"))?;
                }
                _ => return Err(format!("unknown argument: {argument}")),
            }
        }
        if config.port == 0 {
            return Err("port must be greater than zero".to_string());
        }
        if config.upstream.port() == 0 {
            return Err("upstream port must be greater than zero".to_string());
        }
        Ok(Some(config))
    }
}

#[cfg(target_os = "mantos")]
fn mantos_secure_random(output: &mut [u8]) -> bool {
    output
        .chunks_mut(256)
        .all(|part| mantos_sdk::secure_random(part))
}

#[cfg(target_os = "mantos")]
#[no_mangle]
unsafe extern "Rust" fn __getrandom_v03_custom(
    destination: *mut u8,
    length: usize,
) -> Result<(), getrandom::Error> {
    let output = unsafe { std::slice::from_raw_parts_mut(destination, length) };
    if mantos_secure_random(output) {
        Ok(())
    } else {
        Err(getrandom::Error::UNSUPPORTED)
    }
}

fn check_randomness_with(
    fill: impl FnOnce(&mut [u8]) -> Result<(), getrandom::Error>,
) -> Result<(), String> {
    let mut bytes = [0u8; 32];
    fill(&mut bytes)
        .map_err(|_| "secure randomness is unavailable; refusing to start TLS".to_string())?;
    Ok(())
}

fn check_randomness() -> Result<(), String> {
    check_randomness_with(getrandom::fill)
}

fn read_bounded(path: &Path, maximum: usize, description: &str) -> Result<Vec<u8>, String> {
    let file = File::open(path)
        .map_err(|error| format!("cannot open {description} {}: {error}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(maximum as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read {description} {}: {error}", path.display()))?;
    if bytes.len() > maximum {
        return Err(format!("{description} is larger than {maximum} bytes"));
    }
    Ok(bytes)
}

fn tls_config(config: &Config) -> Result<Arc<ServerConfig>, String> {
    let certificate_bytes =
        read_bounded(&config.certificate, MAX_CERTIFICATE_BYTES, "certificate")?;
    let key_bytes = read_bounded(&config.key, MAX_KEY_BYTES, "private key")?;
    let certificates = rustls_pemfile::certs(&mut BufReader::new(&certificate_bytes[..]))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("invalid certificate PEM: {error}"))?;
    if certificates.is_empty() {
        return Err("certificate PEM contains no certificates".to_string());
    }
    let key = rustls_pemfile::private_key(&mut BufReader::new(&key_bytes[..]))
        .map_err(|error| format!("invalid private key PEM: {error}"))?
        .ok_or_else(|| "private key PEM contains no key".to_string())?;
    let provider = Arc::new(provider());
    let server = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| format!("cannot enable TLS 1.3: {error}"))?
        .with_no_client_auth()
        .with_single_cert(certificates, key)
        .map_err(|error| format!("cannot load certificate and key: {error}"))?;
    Ok(Arc::new(server))
}

struct ActiveGuard(Arc<AtomicUsize>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn run(config: Config) -> Result<(), String> {
    check_randomness()?;
    let tls = tls_config(&config)?;
    let listener = TcpListener::bind(("0.0.0.0", config.port))
        .map_err(|error| format!("cannot listen on port {}: {error}", config.port))?;
    eprintln!(
        "reverseproxy: listening on 0.0.0.0:{} -> {}",
        config.port, config.upstream
    );
    let active = Arc::new(AtomicUsize::new(0));
    loop {
        while active.load(Ordering::Acquire) >= MAX_CONNECTIONS {
            thread::sleep(Duration::from_millis(20));
        }
        let (client, _) = listener
            .accept()
            .map_err(|error| format!("accept failed: {error}"))?;
        active.fetch_add(1, Ordering::AcqRel);
        let connection_active = Arc::clone(&active);
        let connection_tls = Arc::clone(&tls);
        let upstream = config.upstream;
        let spawned = thread::Builder::new()
            .name("reverseproxy-connection".to_string())
            .spawn(move || {
                let _guard = ActiveGuard(connection_active);
                let result = TcpStream::connect_timeout(&upstream, CONNECT_TIMEOUT)
                    .map_err(|error| {
                        std::io::Error::new(
                            error.kind(),
                            format!("cannot connect to upstream {upstream}: {error}"),
                        )
                    })
                    .and_then(|upstream| proxy_connection(client, upstream, connection_tls));
                if let Err(error) = result {
                    eprintln!("reverseproxy: connection: {error}");
                }
            });
        if spawned.is_err() {
            active.fetch_sub(1, Ordering::AcqRel);
            eprintln!(
                "reverseproxy: cannot start connection thread: {}",
                spawned.unwrap_err()
            );
        }
    }
}

fn main() {
    match Config::parse(env::args().skip(1)) {
        Ok(Some(config)) => {
            if let Err(error) = run(config) {
                eprintln!("reverseproxy: {error}");
                std::process::exit(1);
            }
        }
        Ok(None) => println!("{USAGE}"),
        Err(error) => {
            eprintln!("reverseproxy: {error}\n{USAGE}");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_bad_arguments() {
        assert!(Config::parse(["--port".to_string(), "not-a-port".to_string()]).is_err());
        assert!(Config::parse(["--upstream".to_string(), "localhost".to_string()]).is_err());
        assert!(Config::parse(["--unknown".to_string()]).is_err());
        assert!(Config::parse(["--port".to_string(), "0".to_string()]).is_err());
        assert!(Config::parse(["--upstream".to_string(), "127.0.0.1:0".to_string()]).is_err());
    }

    #[test]
    fn randomness_failure_is_fatal() {
        assert!(check_randomness_with(|_| Err(getrandom::Error::UNSUPPORTED)).is_err());
    }

    #[test]
    fn defaults_are_local_and_tls() {
        let config = Config::parse(Vec::new()).unwrap().unwrap();
        assert_eq!(config.port, 443);
        assert_eq!(config.upstream.to_string(), "10.0.2.15:80");
    }
}
