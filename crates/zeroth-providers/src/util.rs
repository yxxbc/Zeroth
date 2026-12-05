//! Shared transport helpers for the wire adapters.

use std::time::Duration;

use crate::wire::{LlmError, Result};

/// Build a blocking HTTP client: env proxies (`HTTPS_PROXY`) are picked up
/// automatically; the agent proxy's custom CA is added from `SSL_CERT_FILE` /
/// `ZEROTH_CA_FILE` so `rustls` trusts it. A short connect timeout bounds a
/// hung connect (DNS + TCP + TLS — a blackholed host fails in seconds, not
/// after the full per-operation deadline).
///
/// `op_timeout` is applied via [`reqwest::blocking::ClientBuilder::timeout`],
/// which in the blocking client is a **per-operation** deadline — it bounds the
/// send/header exchange *and* each individual body `read()` (a fresh deadline
/// per read), **not** the total request. It is purely a **stall detector**: an
/// operation that sits longer than this is treated as failed and handed to the
/// retry policy. Cancellation does *not* ride on it — the streaming path runs
/// its blocking operations on a detached transport thread and polls the
/// `CancelToken` while receiving from it (`openai::drain_stream`), so
/// `op_timeout` can be generous (a vision request uploads megabytes of base64)
/// without costing interrupt latency.
///
/// # Errors
/// Returns [`LlmError::Http`] if the client can't be built.
///
/// Clients are cached per `op_timeout` for the life of the process (a
/// `reqwest` client is an `Arc` handle): building one per attempt re-read and
/// re-parsed the CA bundle every turn and — because each fresh client starts
/// an empty connection pool — paid a full TLS handshake per request, defeating
/// the `pool_idle_timeout` set here. The env config a client bakes in (proxy,
/// CA paths) never changes mid-process (this crate forbids `set_var`).
pub fn http_client(op_timeout: Duration) -> Result<reqwest::blocking::Client> {
    // Same-origin redirects only: a provider request carries the config's
    // headers — `x-api-key` among them — and reqwest strips only
    // `Authorization` and cookies across an origin change. A provider that
    // bounces a request to another origin gets the `3xx` back instead
    // (`docs/providers/llm.md`). The client itself is shared with the web
    // tools (`zeroth_web::http`), so both pools stay warm.
    zeroth_web::http::client(op_timeout).map_err(LlmError::Http)
}

/// A transport failure as a person reads it: the classification reqwest knows,
/// not its multi-line debug form. Six words beat a paragraph when the point is
/// "your network is down" (`docs/providers/antigravity.md`).
#[must_use]
pub fn antigravity_transport_text(error: reqwest::Error) -> String {
    let timeout = error.is_timeout();
    let connect = error.is_connect();
    if timeout {
        "the request timed out".to_string()
    } else if connect {
        "could not connect".to_string()
    } else {
        error.without_url().to_string()
    }
}

/// Truncate to at most `max` chars, adding an ellipsis when cut.
pub fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let head: String = s.chars().take(max).collect();
    format!("{head}…")
}

/// `host[:port]` for a request URL — the port only when the URL names one
/// explicitly (`127.0.0.1:11434`), since `api.venice.ai:443` would say
/// nothing the scheme does not. What the status line's `No connection to …`
/// row names (`docs/providers/offline.md`).
pub fn host_label(url: &reqwest::Url) -> String {
    let host = url.host_str().unwrap_or("the provider");
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    }
}

/// An error and every cause under it, joined `: ` — a layer whose own text
/// already spells its source (hyper's do) is not repeated.
pub fn error_chain_message(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let part = cause.to_string();
        if !part.is_empty() && !text.contains(&part) {
            text.push_str(": ");
            text.push_str(&part);
        }
        source = cause.source();
    }
    text
}

/// A failed send's message: the error and every cause under it
/// ([`error_chain_message`]).
pub fn transport_message(error: &reqwest::Error) -> String {
    error_chain_message(error)
}

/// A blocking client that is **not** cached and not meant to outlive its one
/// use — the once-a-day update check (`docs/ops/update.md`).
///
/// [`http_client`]'s cache is right for provider traffic: a warm pool saves a
/// TLS handshake per request. It is wrong for a request that runs once a day
/// and then never again: the client keeps reqwest's internal runtime thread
/// (and its timer) alive for the whole session — measured 2026-11-27, it was
/// the session's fourth thread and the only source of idle CPU wakeups
/// (`docs/ops/startup.md`). Dropped after the request, the thread goes with
/// it.
///
/// # Errors
/// Returns [`LlmError::Http`] if the client can't be built.
pub fn ephemeral_client(op_timeout: Duration) -> Result<reqwest::blocking::Client> {
    zeroth_web::http::ephemeral(op_timeout).map_err(LlmError::Http)
}
