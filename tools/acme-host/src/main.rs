use acme_lib::persist::FilePersist;
use acme_lib::{create_p256_key, Directory, DirectoryUrl};
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage: acme-host --email EMAIL --domain DOMAIN --output DIR --challenge-dir DIR [--directory letsencrypt-staging|letsencrypt|URL]";
const POLL_MS: u64 = 5_000;
const MAX_AUTHORIZATION_STEPS: usize = 32;

#[derive(Debug, PartialEq, Eq)]
struct Config {
    email: String,
    domain: String,
    output: PathBuf,
    challenge_dir: PathBuf,
    directory: String,
}

fn parse_args<I>(args: I) -> Result<Config, String>
where
    I: IntoIterator<Item = String>,
{
    let mut args = args.into_iter();
    let mut email = None;
    let mut domain = None;
    let mut output = None;
    let mut challenge_dir = None;
    let mut directory = "letsencrypt-staging".to_string();
    while let Some(option) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {option}"))?;
        match option.as_str() {
            "--email" => email = Some(value),
            "--domain" => domain = Some(value),
            "--output" => output = Some(PathBuf::from(value)),
            "--challenge-dir" => challenge_dir = Some(PathBuf::from(value)),
            "--directory" => directory = value,
            _ => return Err(format!("unknown option {option}")),
        }
    }
    let config = Config {
        email: email.ok_or_else(|| "--email is required".to_string())?,
        domain: domain.ok_or_else(|| "--domain is required".to_string())?,
        output: output.ok_or_else(|| "--output is required".to_string())?,
        challenge_dir: challenge_dir.ok_or_else(|| "--challenge-dir is required".to_string())?,
        directory,
    };
    if config.email.trim().is_empty()
        || config.domain.trim().is_empty()
        || config.directory.trim().is_empty()
    {
        return Err("email, domain and directory must not be empty".to_string());
    }
    Ok(config)
}

fn challenge_path(root: &Path, token: &str) -> Result<PathBuf, String> {
    if token.is_empty()
        || !token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err("ACME server returned an unsafe HTTP-01 token".to_string());
    }
    Ok(root.join(token))
}

fn write_key(path: &Path, pem: &str) -> Result<(), String> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|error| format!("cannot create {}: {error}", path.display()))?;
    file.write_all(pem.as_bytes())
        .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|error| format!("cannot protect {}: {error}", path.display()))?;
    }
    Ok(())
}

fn run(config: Config) -> Result<(), String> {
    fs::create_dir_all(&config.output)
        .map_err(|error| format!("cannot create output directory: {error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&config.output, fs::Permissions::from_mode(0o700))
            .map_err(|error| format!("cannot protect output directory: {error}"))?;
    }
    fs::create_dir_all(&config.challenge_dir)
        .map_err(|error| format!("cannot create challenge directory: {error}"))?;
    let url = match config.directory.as_str() {
        "letsencrypt" => DirectoryUrl::LetsEncrypt,
        "letsencrypt-staging" => DirectoryUrl::LetsEncryptStaging,
        other => DirectoryUrl::Other(other),
    };
    let persist = FilePersist::new(&config.output);
    let directory = Directory::from_url(persist, url)
        .map_err(|error| format!("cannot read ACME directory: {error}"))?;
    let account = directory
        .account(&config.email)
        .map_err(|error| format!("cannot create ACME account: {error}"))?;
    let mut order = account
        .new_order(&config.domain, &[])
        .map_err(|error| format!("cannot create certificate order: {error}"))?;
    let mut csr_order = None;
    for _ in 0..MAX_AUTHORIZATION_STEPS {
        if let Some(order) = order.confirm_validations() {
            csr_order = Some(order);
            break;
        }
        let authorizations = order
            .authorizations()
            .map_err(|error| format!("cannot read authorizations: {error}"))?;
        if authorizations.is_empty() {
            return Err("ACME order returned no authorizations".to_string());
        }
        for auth in authorizations.iter().filter(|auth| auth.need_challenge()) {
            if auth.api_auth().http_challenge().is_none() {
                return Err(format!(
                    "authorization for {} has no HTTP-01 challenge",
                    auth.domain_name()
                ));
            }
            let challenge = auth.http_challenge();
            if !challenge.need_validate() {
                continue;
            }
            let path = challenge_path(&config.challenge_dir, challenge.http_token())?;
            fs::write(&path, challenge.http_proof())
                .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
            println!("HTTP-01 challenge: {}", path.display());
            challenge
                .validate(POLL_MS)
                .map_err(|error| format!("HTTP-01 validation failed: {error}"))?;
        }
        order
            .refresh()
            .map_err(|error| format!("cannot refresh certificate order: {error}"))?;
    }
    let csr_order =
        csr_order.ok_or_else(|| "certificate authorization did not complete".to_string())?;
    let cert_order = csr_order
        .finalize_pkey(create_p256_key(), POLL_MS)
        .map_err(|error| format!("cannot finalize certificate order: {error}"))?;
    let certificate = cert_order
        .download_and_save_cert()
        .map_err(|error| format!("cannot download certificate: {error}"))?;
    let cert_path = config.output.join("cert.pem");
    let key_path = config.output.join("key.pem");
    fs::write(&cert_path, certificate.certificate())
        .map_err(|error| format!("cannot write {}: {error}", cert_path.display()))?;
    write_key(&key_path, certificate.private_key())?;
    println!("certificate: {}", cert_path.display());
    println!("private key: {}", key_path.display());
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let config = match parse_args(args) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("acme-host: {error}\n{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    match run(config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("acme-host: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_staging_default_and_custom_directory() {
        let config = parse_args(
            [
                "--email",
                "admin@example.com",
                "--domain",
                "example.com",
                "--output",
                "out",
                "--challenge-dir",
                "challenges",
            ]
            .into_iter()
            .map(str::to_string),
        )
        .unwrap();
        assert_eq!(config.directory, "letsencrypt-staging");
        let config = parse_args(
            [
                "--email",
                "admin@example.com",
                "--domain",
                "example.com",
                "--output",
                "out",
                "--challenge-dir",
                "challenges",
                "--directory",
                "http://localhost:14000/dir",
            ]
            .into_iter()
            .map(str::to_string),
        )
        .unwrap();
        assert_eq!(config.directory, "http://localhost:14000/dir");
    }

    #[test]
    fn rejects_unsafe_challenge_tokens() {
        assert!(challenge_path(Path::new("challenges"), "safe_token-123").is_ok());
        assert!(challenge_path(Path::new("challenges"), "../secret").is_err());
        assert!(challenge_path(Path::new("challenges"), "a/b").is_err());
    }
}
