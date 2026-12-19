//! Cloud AI providers: the destination, the TLS connection and the stored API key.
//!
//! `CloudProvider` is the interface every cloud protocol implements; the only
//! implementation in v0.1 is `OpenAiCompatible` (the OpenAI-compatible HTTP format).
//! Vendor-specific protocols are not implemented; one would be another implementation
//! of the same interface, selected by the `protocol` of the registration.
//!
//! What this module guarantees:
//! - **Destination**: a request goes to the host and port a person approved when the
//!   provider was registered, over HTTPS only. No redirect is followed, no proxy
//!   setting or environment variable is read, and there is no plain-HTTP mode.
//! - **Server identity**: the TLS handshake is completed and the certificate verified
//!   for the registered host name *before* any part of the request, including the API
//!   key, is written. The certificate is checked by Windows (system trust store), or,
//!   when the registration names CA certificates, against those and nothing else.
//! - **API key**: stored sealed for the current Windows user (`carat-protect`), bound
//!   to the provider id and destination. It is read only to be put into the
//!   `Authorization` header of a verified connection. It is never written to a log,
//!   an error text, the registry or standard output.
//!
//! Who may send what is decided in `ai.rs` (capability `ai.cloud`, the program's
//! `[ai].cloud` declaration and the user's approval); this module only sends.

use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use carat_protect as protect;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};

use crate::ai::Provider;
use crate::http::{self, Ctl, Exchange, HttpError};

const KEY_PURPOSE: &str = "ai-credential/2";
pub const KEY_MAX: usize = 4096;

/// A registered cloud destination.
#[derive(Clone)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    /// Path prefix of the API, without a trailing slash ("" or e.g. "/v1").
    pub base: String,
    /// Connect to this address instead of asking DNS. The certificate must still be
    /// valid for `host`.
    pub fixed: Option<IpAddr>,
    /// When not empty: the only trust anchors for this destination.
    pub anchors: Vec<CertificateDer<'static>>,
}

fn dns_host(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    let label_ok = |l: &&str| !l.is_empty() && l.len() <= 63 && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') && !l.starts_with('-') && !l.ends_with('-');
    host.len() <= 253 && labels.len() >= 2 && labels.iter().all(label_ok) && !labels.last().is_some_and(|l| l.bytes().all(|b| b.is_ascii_digit()))
}

/// Parse `https://<dns-host>[:port][/base/path]`. Lower-case DNS names only: no IP
/// literal, no user info, no query, no fragment, no other scheme.
pub fn parse_url(url: &str) -> Result<(String, u16, String), String> {
    let rest = url.strip_prefix("https://").ok_or("the URL must start with https:// (a cloud provider is never contacted without TLS)")?;
    if rest.contains(['?', '#', '@', '\\', ' ']) {
        return Err("the URL must be https://<host>[:port][/path] (no query, fragment or user)".to_string());
    }
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok().filter(|p| *p != 0).ok_or("the port must be 1-65535")?),
        None => (authority, 443),
    };
    if !dns_host(host) {
        return Err(format!("`{host}` is not accepted as a cloud host: a lower-case DNS name with at least one dot is required (no IP address, no wildcard)"));
    }
    let base = path.trim_end_matches('/');
    if base.contains("..") || base.contains("//") || !base.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b'~')) {
        return Err("the path of the URL contains characters that are not accepted".to_string());
    }
    Ok((host.to_string(), port, base.to_string()))
}

/// The certificates of a PEM file, or an error when it holds none.
pub fn parse_anchors(pem: &[u8]) -> Result<Vec<CertificateDer<'static>>, String> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(pem).collect::<Result<_, _>>().map_err(|e| format!("the CA file is not valid PEM ({e:?})"))?;
    if certs.is_empty() {
        return Err("the CA file contains no certificate".to_string());
    }
    Ok(certs)
}

impl Endpoint {
    pub fn of(provider: &Provider) -> Result<Endpoint, String> {
        let (host, port, base) = parse_url(provider.url.as_deref().unwrap_or(""))?;
        let fixed = match &provider.fixed_address {
            Some(text) => Some(text.parse::<IpAddr>().map_err(|_| "the fixed address of the registration is not an IP address".to_string())?),
            None => None,
        };
        let mut anchors = Vec::new();
        for text in &provider.ca_certificates {
            let der: Option<Vec<u8>> = (0..text.len()).step_by(2).map(|i| text.get(i..i + 2).and_then(|pair| u8::from_str_radix(pair, 16).ok())).collect();
            anchors.push(CertificateDer::from(der.filter(|d| !d.is_empty() && text.len() % 2 == 0).ok_or("a CA certificate of the registration is damaged")?));
        }
        Ok(Endpoint { host, port, base, fixed, anchors })
    }

    /// `host:port`, as written to the audit log.
    pub fn destination(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    fn tls_config(&self) -> Result<rustls::ClientConfig, HttpError> {
        let untrusted = |m: String| HttpError::Untrusted(m);
        // The `ring` provider: no C toolchain beyond MSVC is needed to build it. It has
        // no post-quantum key exchange.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let builder = rustls::ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().map_err(|e| untrusted(format!("TLS setup: {e}")))?;
        if self.anchors.is_empty() {
            let verifier = rustls_platform_verifier::Verifier::new(provider).map_err(|e| untrusted(format!("the Windows certificate check is not available: {e}")))?;
            Ok(builder.dangerous().with_custom_certificate_verifier(Arc::new(verifier)).with_no_client_auth())
        } else {
            let mut roots = rustls::RootCertStore::empty();
            for cert in &self.anchors {
                roots.add(cert.clone()).map_err(|e| untrusted(format!("a registered CA certificate is not usable: {e}")))?;
            }
            Ok(builder.with_root_certificates(roots).with_no_client_auth())
        }
    }
}

fn connect(endpoint: &Endpoint, ctl: &Ctl) -> Result<TcpStream, HttpError> {
    let addrs: Vec<SocketAddr> = match endpoint.fixed {
        Some(ip) => vec![SocketAddr::new(ip, endpoint.port)],
        None => (endpoint.host.as_str(), endpoint.port).to_socket_addrs().map_err(|e| HttpError::Unreachable(format!("the host name could not be resolved: {e}")))?.collect(),
    };
    let mut last = "no address".to_string();
    for addr in addrs.iter().take(4) {
        ctl.check()?;
        match TcpStream::connect_timeout(addr, ctl.remaining().min(Duration::from_secs(10)).max(Duration::from_millis(1))) {
            Ok(stream) => return Ok(stream),
            Err(e) => last = e.to_string(),
        }
    }
    Err(HttpError::Unreachable(last))
}

/// POST `body` to `<base><path>` of the endpoint. The key, if any, is sent as a bearer
/// token, and only after the server proved its identity.
pub fn post(endpoint: &Endpoint, path: &str, key: Option<&str>, body: &[u8], ctl: &Ctl) -> Result<Exchange, HttpError> {
    ctl.check()?;
    let config = endpoint.tls_config()?;
    let name = ServerName::try_from(endpoint.host.clone()).map_err(|_| HttpError::Untrusted("the host name is not valid for TLS".to_string()))?;
    let mut conn = rustls::ClientConnection::new(Arc::new(config), name).map_err(|e| HttpError::Untrusted(format!("TLS setup: {e}")))?;
    let mut socket = connect(endpoint, ctl)?;
    let _ = socket.set_nodelay(true);
    let _ = socket.set_read_timeout(Some(Duration::from_millis(200)));
    let _ = socket.set_write_timeout(Some(ctl.remaining().max(Duration::from_millis(1))));
    // The whole handshake, certificate check included, before a single request byte.
    while conn.is_handshaking() {
        ctl.check()?;
        match conn.complete_io(&mut socket) {
            Ok(_) => {}
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {}
            Err(e) => {
                let why = match e.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>()) {
                    Some(rustls::Error::InvalidCertificate(reason)) => format!("certificate not accepted: {reason:?}"),
                    Some(other) => format!("no valid TLS session: {other}"),
                    None => format!("the TLS handshake did not complete: {e}"),
                };
                return Err(HttpError::Untrusted(why));
            }
        }
    }
    let host_header = if endpoint.port == 443 { endpoint.host.clone() } else { endpoint.destination() };
    let bearer = key.map(|k| format!("Bearer {k}"));
    let headers: Vec<(&str, &str)> = bearer.iter().map(|b| ("Authorization", b.as_str())).collect();
    let mut tls = rustls::Stream::new(&mut conn, &mut socket);
    let reply = http::exchange(&mut tls, "POST", &format!("{}{path}", endpoint.base), &host_header, &headers, Some(body), ctl)?;
    if (300..400).contains(&reply.status) {
        return Err(HttpError::Protocol(format!("the server answered HTTP {} (a redirect); redirects are not followed", reply.status)));
    }
    Ok(reply)
}

// ---- The provider interface ---------------------------------------------------------------

/// The two operations the Runtime needs from a cloud model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Chat,
    Embeddings,
}

/// A cloud protocol. The request and response bodies are in the common
/// (OpenAI-compatible) JSON form that `ai.rs` builds and validates; an implementation
/// for another protocol translates to and from it. An implementation sends to its
/// registered destination only and never logs or returns key material.
pub trait CloudProvider: Send + Sync {
    /// `host:port`, as written to the audit log.
    fn destination(&self) -> String;
    fn send(&self, operation: Operation, body: &[u8], ctl: &Ctl) -> Result<Exchange, HttpError>;
}

pub const PROTOCOL_OPENAI: &str = "openai_compatible";

/// The generic OpenAI-compatible provider: `POST <base>/chat/completions` and
/// `POST <base>/embeddings` with an optional bearer key.
pub struct OpenAiCompatible {
    endpoint: Endpoint,
    key: Option<String>,
}

impl CloudProvider for OpenAiCompatible {
    fn destination(&self) -> String {
        self.endpoint.destination()
    }
    fn send(&self, operation: Operation, body: &[u8], ctl: &Ctl) -> Result<Exchange, HttpError> {
        let path = match operation {
            Operation::Chat => "/chat/completions",
            Operation::Embeddings => "/embeddings",
        };
        post(&self.endpoint, path, self.key.as_deref(), body, ctl)
    }
}

/// The implementation for a registration. An unknown protocol is an error, never a
/// fallback to another protocol.
pub fn provider_for(provider: &Provider, key: Option<String>) -> Result<Arc<dyn CloudProvider>, String> {
    match provider.protocol.as_deref().unwrap_or(PROTOCOL_OPENAI) {
        PROTOCOL_OPENAI => Ok(Arc::new(OpenAiCompatible { endpoint: Endpoint::of(provider)?, key })),
        other => Err(format!("cloud protocol `{other}` is not supported by this Runtime")),
    }
}

// ---- API key store ---------------------------------------------------------------------

/// A key that can be put into one header line.
pub fn check_key(key: &str) -> Result<(), &'static str> {
    if key.is_empty() {
        return Err("the key is empty");
    }
    if key.len() > KEY_MAX {
        return Err("the key is too long");
    }
    if !key.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err("the key contains a space, a line break or a character outside printable ASCII");
    }
    Ok(())
}

pub fn key_file(ai_dir: &Path, provider_id: &str) -> PathBuf {
    ai_dir.join("credentials").join(format!("{}.seal", &carat_pkg::sha256_hex(format!("carat-ai-credential\0{provider_id}").as_bytes())[..32]))
}

/// The key is sealed for this provider id and this destination: after the provider is
/// registered again with another URL or address, the old key does not open.
fn key_context(provider: &Provider) -> Vec<u8> {
    format!(
        "{}\0{}\0{}\0{}\0{}",
        provider.id,
        provider.url.as_deref().unwrap_or(""),
        provider.fixed_address.as_deref().unwrap_or(""),
        provider.ca_sha256.as_deref().unwrap_or(""),
        provider.protocol.as_deref().unwrap_or(PROTOCOL_OPENAI)
    )
    .into_bytes()
}

/// A stored key and the id of this storing. The id changes every time a key is stored;
/// it lets cached results be tied to "the key in use" without containing the key.
#[derive(PartialEq)]
pub struct StoredKey {
    pub key: String,
    pub generation: String,
}

impl std::fmt::Debug for StoredKey {
    /// Never the key.
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "StoredKey(generation {})", self.generation)
    }
}

pub fn store_key(ai_dir: &Path, provider: &Provider, key: &str) -> Result<(), String> {
    check_key(key).map_err(str::to_string)?;
    let generation = crate::winsys::random_secret(16).ok_or("the system random generator is not available")?.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let sealed = protect::seal(KEY_PURPOSE, &key_context(provider), None, format!("{generation}\n{key}").as_bytes()).map_err(|e| e.to_string())?;
    protect::write_atomic(&key_file(ai_dir, &provider.id), &sealed, &crate::winsys::random_hex(4))
}

/// Ok(None): no key is stored. Err: a file is there but cannot be used (the text never
/// contains key material).
pub fn load_key(ai_dir: &Path, provider: &Provider) -> Result<Option<StoredKey>, String> {
    let bytes = match std::fs::read(key_file(ai_dir, &provider.id)) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("the stored API key cannot be read ({e})")),
    };
    let opened = protect::open(KEY_PURPOSE, &key_context(provider), &bytes).map_err(|e| format!("the stored API key cannot be used ({e}); store it again with carat ai set-key"))?;
    let damaged = || "the stored API key is damaged; store it again with carat ai set-key".to_string();
    let text = String::from_utf8(opened.plaintext).map_err(|_| damaged())?;
    let (generation, key) = text.split_once('\n').ok_or_else(damaged)?;
    check_key(key).map_err(|_| damaged())?;
    Ok(Some(StoredKey { key: key.to_string(), generation: generation.to_string() }))
}

pub fn delete_key(ai_dir: &Path, provider_id: &str) -> bool {
    std::fs::remove_file(key_file(ai_dir, provider_id)).is_ok()
}

pub fn has_key(ai_dir: &Path, provider_id: &str) -> bool {
    key_file(ai_dir, provider_id).is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_urls_with_a_dns_host_are_accepted() {
        assert_eq!(parse_url("https://api.example.com").unwrap(), ("api.example.com".to_string(), 443, String::new()));
        assert_eq!(parse_url("https://api.example.com:8443/v1/").unwrap(), ("api.example.com".to_string(), 8443, "/v1".to_string()));
        assert_eq!(parse_url("https://a-b.example.co.jp/openai/v1").unwrap().2, "/openai/v1");
        for bad in [
            "http://api.example.com",
            "api.example.com",
            "https://127.0.0.1",
            "https://10.0.0.5:443/v1",
            "https://[::1]/v1",
            "https://localhost",
            "https://API.example.com",
            "https://*.example.com",
            "https://user:pw@api.example.com",
            "https://api.example.com/v1?key=1",
            "https://api.example.com/v1#x",
            "https://api.example.com/../v1",
            "https://api.example.com:0",
            "https://api.example.com:99999",
            "https://-bad.example.com",
            "https://api.example.com/a b",
            "ftp://api.example.com",
        ] {
            assert!(parse_url(bad).is_err(), "{bad} must be refused");
        }
    }

    #[test]
    fn a_key_must_fit_into_one_header_line() {
        assert!(check_key("sk-test_ABC.123-xyz").is_ok());
        for bad in ["", "two words", "line\nbreak", "cr\rhere", "tab\there", "\u{9375}", &"k".repeat(KEY_MAX + 1)] {
            assert!(check_key(bad).is_err());
        }
    }

    fn provider(id: &str, url: &str) -> Provider {
        serde_json::from_value(serde_json::json!({"id": id, "kind": "cloud", "url": url, "exe": null, "exe_sha256": null, "model_file": null, "model_sha256": null, "device": null,
            "models": [], "registered_utc": "", "approver_sid": ""}))
        .unwrap()
    }

    #[test]
    fn a_stored_key_is_sealed_and_bound_to_its_destination() {
        let dir = std::env::temp_dir().join(format!("carat-cloud-key-{}-{}", std::process::id(), crate::winsys::random_hex(3)));
        let p = provider("e2e-unit", "https://api.example.com/v1");
        assert_eq!(load_key(&dir, &p), Ok(None));
        store_key(&dir, &p, "sk-UNIT-KEY-MARKER-7719").unwrap();
        assert!(has_key(&dir, "e2e-unit"));
        let raw = std::fs::read(key_file(&dir, "e2e-unit")).unwrap();
        assert!(!raw.windows(15).any(|w| w == b"UNIT-KEY-MARKER"), "the key must not be readable in the file");
        let first = load_key(&dir, &p).unwrap().unwrap();
        assert_eq!(first.key, "sk-UNIT-KEY-MARKER-7719");
        assert!(!format!("{first:?}").contains("UNIT-KEY"), "debug output never shows the key");
        // Storing again (even the same key) is a new generation: cached results of the old one are not reused.
        store_key(&dir, &p, "sk-UNIT-KEY-MARKER-7719").unwrap();
        assert_ne!(load_key(&dir, &p).unwrap().unwrap().generation, first.generation);
        // Another CA for the same URL is another connection setting: the key does not open.
        let mut repinned = provider("e2e-unit", "https://api.example.com/v1");
        repinned.ca_sha256 = Some("ab".repeat(32));
        assert!(load_key(&dir, &repinned).is_err());
        // The same provider id pointing somewhere else must not get the key.
        let moved = load_key(&dir, &provider("e2e-unit", "https://other.example.net/v1")).unwrap_err();
        assert!(!moved.contains("UNIT-KEY"), "an error never shows the key");
        assert!(store_key(&dir, &p, "bad key").is_err());
        assert!(delete_key(&dir, "e2e-unit"));
        assert_eq!(load_key(&dir, &p), Ok(None));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
