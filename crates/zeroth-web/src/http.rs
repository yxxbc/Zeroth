//! The blocking HTTP client every web request shares.
//!
//! One cached client per operation timeout: a fresh `reqwest` client starts an
//! empty connection pool and re-reads the CA bundle, so building one per
//! request paid a TLS handshake every time. Env proxies are picked up
//! automatically; an agent proxy's custom CA is added from `ZEROTH_CA_FILE` /
//! `SSL_CERT_FILE`.

use std::time::Duration;

/// A client for `op_timeout` (a per-operation deadline, not a total-request
/// one), cached for the life of the process.
#[must_use = "the client is the result"]
pub fn client(op_timeout: Duration) -> Result<reqwest::blocking::Client, String> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    type Cache = Mutex<HashMap<Duration, reqwest::blocking::Client>>;
    static CLIENTS: OnceLock<Cache> = OnceLock::new();
    let cache = CLIENTS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(map) = cache.lock()
        && let Some(client) = map.get(&op_timeout)
    {
        return Ok(client.clone());
    }
    let client = build(op_timeout)?;
    if let Ok(mut map) = cache.lock() {
        map.insert(op_timeout, client.clone());
    }
    Ok(client)
}

/// A blocking client that is **not** cached and not meant to outlive its one
/// use — the once-a-day update check (`docs/ops/update.md`).
///
/// [`client`]'s cache is right for provider traffic: a warm pool saves a TLS
/// handshake per request. It is wrong for a request that runs once a day and
/// then never again: the client keeps reqwest's internal runtime thread (and
/// its timer) alive for the whole session (`docs/ops/startup.md`). Dropped
/// after the request, the thread goes with it.
pub fn ephemeral(op_timeout: Duration) -> Result<reqwest::blocking::Client, String> {
    build(op_timeout)
}

/// The single place a client's policy is set.
fn build(op_timeout: Duration) -> Result<reqwest::blocking::Client, String> {
    let mut builder = reqwest::blocking::Client::builder()
        .pool_idle_timeout(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(10))
        .timeout(op_timeout)
        // A redirect may only stay on the first request's origin: a request
        // carries custom headers (`x-api-key`, config headers) that reqwest
        // does not strip across an origin change.
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let same_origin = attempt
                .previous()
                .first()
                .is_some_and(|first| first.origin() == attempt.url().origin());
            if attempt.previous().len() >= 10 {
                attempt.error("too many redirects")
            } else if same_origin {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }));
    for cert in extra_root_certificates() {
        builder = builder.add_root_certificate(cert);
    }
    builder.build().map_err(|error| error.to_string())
}

/// Extra trust roots loaded from `ZEROTH_CA_FILE` or `SSL_CERT_FILE` — the
/// agent proxy's CA bundle, so real calls work behind it. Best-effort: an
/// unreadable or malformed file yields no extra roots (the built-in Mozilla
/// roots still apply). Boundary code — reads the environment and the filesystem.
fn extra_root_certificates() -> Vec<reqwest::Certificate> {
    let Some(path) =
        std::env::var_os("ZEROTH_CA_FILE").or_else(|| std::env::var_os("SSL_CERT_FILE"))
    else {
        return Vec::new();
    };
    let Ok(pem) = std::fs::read(&path) else {
        return Vec::new();
    };
    reqwest::Certificate::from_pem_bundle(&pem).unwrap_or_default()
}
