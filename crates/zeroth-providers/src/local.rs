//! Local model servers, pure half: `/login`'s **Sign in with a local model**
//! (`docs/providers/local-models.md`).
//!
//! A host typed into that field is read by [`base_from_host`] against the
//! provider file's own base (LM Studio, or a llama.cpp / vLLM the user
//! described in their own file; Ollama has its own grammar in
//! [`crate::ollama::host_url`]). The connection test's answer is a
//! [`Verdict`], built by [`verdict`] from the same model listing `/model`
//! fetches — and the same sentences answer a session's request that a
//! stopped local server refused ([`refused_advice`]) or refused for a
//! reason the user can fix ([`refusal_advice`]).
//!
//! Everything here is pure and unit-tested; the request itself runs at the
//! boundary (`tui::login`).

use std::net::Ipv6Addr;

use super::{LlmError, Result};
use crate::models::ModelEntry;
pub use zeroth_model::catalog::Verdict;

/// What a bare host borrows from the provider file's base: its scheme, its
/// explicit port, and its API path (`""` when the base has none).
#[derive(Debug, Clone)]
struct Template {
    scheme: String,
    port: Option<u16>,
    path: String,
}

impl Template {
    fn of(base: &str) -> Self {
        match url::Url::parse(base) {
            Ok(url) => Self {
                scheme: url.scheme().to_string(),
                port: url.port(),
                path: url.path().trim_end_matches('/').to_string(),
            },
            Err(_) => Self {
                scheme: "http".to_string(),
                port: None,
                path: String::new(),
            },
        }
    }
}

/// Split `host[:port]` the way a URL's authority reads: a bracketed IPv6
/// address with an optional port, a bare IPv6 address (nothing can follow
/// one unbracketed), or a name / IPv4 with an optional numeric port. A port
/// that is not a number stays on the host, so the connection test reports
/// the address exactly as typed.
fn split_authority(authority: &str) -> (String, Option<u16>) {
    if let Some(rest) = authority.strip_prefix('[')
        && let Some((host, after)) = rest.split_once(']')
    {
        let port = after.strip_prefix(':').and_then(|p| p.parse().ok());
        return (host.to_string(), port);
    }
    if authority.parse::<Ipv6Addr>().is_ok() {
        return (authority.to_string(), None);
    }
    if let Some((host, port)) = authority.rsplit_once(':')
        && !host.contains(':')
        && let Ok(port) = port.parse::<u16>()
    {
        return (host.to_string(), Some(port));
    }
    (authority.to_string(), None)
}

/// Turn a bind address into one a client can connect to, and bracket an IPv6
/// literal for use inside a URL.
fn dialable(host: &str) -> String {
    let host = match host {
        "0.0.0.0" => "127.0.0.1",
        "::" => "::1",
        other => other,
    };
    if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

/// The API base a server address names, completed from `template` — the
/// provider file's own base (`http://127.0.0.1:1234/v1`):
///
/// - **empty** is the template itself;
/// - **no scheme** takes the template's, and **no port** the template's — so
///   `localhost:1234` and `gpu-box` are servers, the way LM Studio's own
///   server page shows them;
/// - **an explicit scheme** brings its own default port, Ollama's rule
///   (`http://gpu-box` is port 80, not 1234);
/// - **no path** takes the template's API path (`/v1`), while a path is the
///   API base itself, taken as typed — a reverse proxy's `…/openai`;
/// - an **unspecified bind address** (`0.0.0.0`, `::`) becomes the loopback a
///   client can actually connect to.
///
/// A trailing slash is trimmed either way. What comes back is not validated:
/// an address that is no URL at all is the connection test's to report.
#[must_use]
pub fn base_from_host(raw: &str, template: &str) -> String {
    let template_base = template.trim().trim_end_matches('/');
    let raw = raw.trim();
    if raw.is_empty() {
        return template_base.to_string();
    }
    let lent = Template::of(template_base);
    let (scheme, rest, typed_scheme) = match raw.split_once("://") {
        Some((scheme, rest)) => (scheme.to_ascii_lowercase(), rest, true),
        None => (lent.scheme.clone(), raw, false),
    };
    let (authority, path) = match rest.find('/') {
        Some(at) => (&rest[..at], rest[at..].trim_end_matches('/')),
        None => (rest, ""),
    };
    let (host, port) = split_authority(authority);
    // A scheme typed is a URL meant: its port is the scheme's own.
    let port = match (typed_scheme, port) {
        (true, typed) => typed,
        (false, Some(typed)) => Some(typed),
        (false, None) => lent.port,
    }
    .map_or_else(String::new, |port| format!(":{port}"));
    let path = if path.is_empty() {
        lent.path.as_str()
    } else {
        path
    };
    format!("{scheme}://{}{port}{path}", dialable(&host))
}

/// The address a field offers for a base: the server, without the API path
/// [`base_from_host`] puts back — `http://127.0.0.1:1234` for LM Studio's
/// `http://127.0.0.1:1234/v1`, which is how LM Studio's own server page
/// shows it. A base whose path is not `template`'s is shown whole.
#[must_use]
pub fn server_address(base: &str, template: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    let api_path = Template::of(template.trim().trim_end_matches('/')).path;
    if api_path.is_empty() {
        return base.to_string();
    }
    match base.strip_suffix(api_path.as_str()) {
        // Only when what is left is a bare server: a prefix before the API
        // path is a reverse proxy's, and dropping the path would lose it.
        Some(server)
            if server.split_once("://").is_some_and(|(_, authority)| {
                !authority.is_empty() && !authority.contains('/')
            }) =>
        {
            server.to_string()
        }
        _ => base.to_string(),
    }
}

/// `host[:port]` of a base — what a connection test's sentences call the
/// server (`127.0.0.1:1234`), the port only when the URL names one — or
/// `None` when the base is no http(s) URL with a host: no address a test
/// could try, which the page says before trying.
#[must_use]
pub fn server_label(base: &str) -> Option<String> {
    let url = url::Url::parse(base).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str().filter(|host| !host.is_empty())?;
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    })
}

/// The verdict for an address no connection could be made to at all — one
/// [`server_label`] finds no server in — answered before any request, with
/// the server's own address (`example`) as the form one takes.
#[must_use]
pub fn unusable_address(typed: &str, example: &str) -> Verdict {
    Verdict::Failed(zeroth_state::i18n::app::local_unusable_address(
        typed, example,
    ))
}

/// Why a connection could not be made, in the order the tells are checked.
enum ConnectCause {
    Refused,
    Unresolved,
    UntrustedCertificate,
    NoHttps,
    TimedOut,
    Other,
}

/// Read a transport message's cause. TLS handshakes answered in plain HTTP
/// are the last special case: rustls reads the reply as a record of the
/// wrong type.
fn connect_cause(message: &str) -> ConnectCause {
    let lower = message.to_ascii_lowercase();
    if lower.contains("connection refused") {
        return ConnectCause::Refused;
    }
    if [
        "dns error",
        "failed to lookup",
        "name or service not known",
        "nodename nor servname",
        "no such host",
    ]
    .iter()
    .any(|tell| lower.contains(tell))
    {
        return ConnectCause::Unresolved;
    }
    if lower.contains("certificate") {
        return ConnectCause::UntrustedCertificate;
    }
    if lower.contains("corrupt message") || lower.contains("invalidcontenttype") {
        return ConnectCause::NoHttps;
    }
    if timed_out(&lower) {
        return ConnectCause::TimedOut;
    }
    ConnectCause::Other
}

/// Did the operation run out of time?
fn timed_out(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("timed out") || lower.contains("timeout")
}

/// The sentence for a server that refused the connection.
fn not_running(name: &str, server: &str) -> String {
    zeroth_state::i18n::app::local_not_running(name, server)
}

/// The sentence for a server that never answered.
fn no_answer(server: &str) -> String {
    format!(
        "{server} did not answer in time — check the address, and that nothing blocks the port."
    )
}

/// The sentence for a connection that could not be made, by its cause.
fn connect_failure(name: &str, server: &str, message: &str) -> String {
    match connect_cause(message) {
        ConnectCause::Refused => not_running(name, server),
        ConnectCause::Unresolved => zeroth_state::i18n::app::local_could_not_find(server),
        ConnectCause::UntrustedCertificate => {
            zeroth_state::i18n::app::local_untrusted_certificate(server)
        }
        ConnectCause::NoHttps => zeroth_state::i18n::app::local_no_https(server),
        ConnectCause::TimedOut => no_answer(server),
        ConnectCause::Other => zeroth_state::i18n::app::local_could_not_connect(server, message),
    }
}

/// Read a connection test's result — the server's model listing, fetched the
/// way `/model` fetches it — as a [`Verdict`]. `name` is the provider's label
/// (`LM Studio`) and `server` the address the sentences name
/// (`127.0.0.1:1234`).
///
/// The sentences say what to do rather than what went wrong inside the
/// client: a refused connection is a server not running (or not there), a
/// name that will not resolve is a typo, a 404 or a body that is not the
/// listing is something else listening on that port, and an untrusted
/// certificate is the one failure fixable from this side — by trusting it
/// (asking whether to accept it is future work, `docs/providers/local-models.md`).
#[must_use]
pub fn verdict(name: &str, server: &str, result: &Result<Vec<ModelEntry>>) -> Verdict {
    let error = match result {
        Ok(models) => return Verdict::Passed(models.len()),
        Err(error) => error,
    };
    let text = match error {
        LlmError::Api {
            status: 401 | 403, ..
        } => {
            return Verdict::Unauthorized(zeroth_state::i18n::app::local_verdict_unauthorized(
                name, server,
            ));
        }
        LlmError::Api { status: 404, .. } | LlmError::Decode(_) => {
            zeroth_state::i18n::app::local_verdict_not_listing(server, name)
        }
        LlmError::Api { .. } => {
            zeroth_state::i18n::app::local_verdict_answered(name, server, &error.to_string())
        }
        LlmError::Unreachable { message, .. } => connect_failure(name, server, message),
        LlmError::Http(message) if timed_out(message) => no_answer(server),
        LlmError::Http(message) => zeroth_state::i18n::app::local_http_failed(server, message),
        LlmError::Cancelled => zeroth_state::i18n::app::local_test_stopped().to_string(),
    };
    Verdict::Failed(text)
}

/// The advice for a session's request that a keyless server on **this
/// machine** refused: the server is not running, which is something to start
/// rather than an outage to wait out (`docs/providers/offline.md`), said in the `/login`
/// test's own words. `None` for a server elsewhere, whose refusal is the
/// network and is waited for like any provider's, and for any other cause.
#[must_use]
pub fn refused_advice(name: &str, base: &str, message: &str) -> Option<String> {
    let server = server_label(base)?;
    let refused = message.to_ascii_lowercase().contains("connection refused");
    (refused && crate::ollama::is_local_base(base)).then(|| not_running(name, &server))
}

/// LM Studio's words for a prompt longer than the context it loaded the model
/// with: its engine's (`… is greater than the context length.`) and its own
/// longer form (`… the model is loaded with context length of only 4096
/// tokens, which is not enough.`).
const OVERFLOW_TELLS: [&str; 2] = ["greater than the context length", "context length of only"];

/// The advice for a session's request that a keyless server refused, in words
/// that say what to do (`docs/providers/local-models.md`): a prompt longer than the
/// context LM Studio loaded `model` with, and a token the server wants.
/// `None` keeps the server's own body, which for everything else is the best
/// account. `name` is the provider's label and `base` its chat base.
#[must_use]
pub fn refusal_advice(
    name: &str,
    base: &str,
    model: &str,
    status: u16,
    body: &str,
) -> Option<String> {
    let lower = body.to_ascii_lowercase();
    if OVERFLOW_TELLS.iter().any(|tell| lower.contains(tell)) {
        return Some(zeroth_state::i18n::app::local_context_too_small(model));
    }
    if matches!(status, 401 | 403) {
        let server = server_label(base)?;
        return Some(zeroth_state::i18n::app::local_refusal_wants_token(
            name, &server,
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::LlmError;

    const LMS: &str = "http://127.0.0.1:1234/v1";

    // ---- the address grammar ----

    #[test]
    fn nothing_typed_means_the_files_base() {
        assert_eq!(base_from_host("", LMS), LMS);
        assert_eq!(base_from_host(" \n", LMS), LMS);
        assert_eq!(base_from_host("", "http://127.0.0.1:1234/v1/"), LMS);
    }

    #[test]
    fn a_host_alone_borrows_scheme_port_and_path() {
        assert_eq!(
            base_from_host("localhost:1234", LMS),
            "http://localhost:1234/v1"
        );
        assert_eq!(base_from_host("gpu", LMS), "http://gpu:1234/v1");
        assert_eq!(
            base_from_host("192.168.1.20:4321", LMS),
            "http://192.168.1.20:4321/v1"
        );
    }

    #[test]
    fn a_typed_scheme_decides_the_default_port() {
        assert_eq!(base_from_host("http://gpu", LMS), "http://gpu/v1");
        assert_eq!(
            base_from_host("https://lms.example.com", LMS),
            "https://lms.example.com/v1"
        );
        assert_eq!(
            base_from_host("HTTP://gpu:5678/", LMS),
            "http://gpu:5678/v1"
        );
    }

    #[test]
    fn a_path_is_the_api_base_itself() {
        assert_eq!(
            base_from_host("http://gpu:1234/v1", LMS),
            "http://gpu:1234/v1"
        );
        assert_eq!(
            base_from_host("https://proxy.example/openai/", LMS),
            "https://proxy.example/openai"
        );
        assert_eq!(
            base_from_host("gpu/studio/v1", LMS),
            "http://gpu:1234/studio/v1"
        );
    }

    #[test]
    fn a_bind_address_becomes_something_a_client_can_dial() {
        assert_eq!(
            base_from_host("0.0.0.0:1234", LMS),
            "http://127.0.0.1:1234/v1"
        );
        assert_eq!(base_from_host("[::]", LMS), "http://[::1]:1234/v1");
    }

    #[test]
    fn an_ipv6_literal_is_bracketed_once() {
        assert_eq!(base_from_host("[::1]:1234", LMS), "http://[::1]:1234/v1");
        assert_eq!(base_from_host("::1", LMS), "http://[::1]:1234/v1");
        assert_eq!(
            base_from_host("http://[fe80::1]", LMS),
            "http://[fe80::1]/v1"
        );
    }

    #[test]
    fn the_field_offers_the_server_and_the_round_trip_holds() {
        assert_eq!(server_address(LMS, LMS), "http://127.0.0.1:1234");
        assert_eq!(
            server_address("http://gpu:1234/v1/", LMS),
            "http://gpu:1234"
        );
        assert_eq!(
            server_address("https://proxy.example/openai", LMS),
            "https://proxy.example/openai"
        );
        assert_eq!(
            server_address("http://127.0.0.1:11434", "http://127.0.0.1:11434"),
            "http://127.0.0.1:11434"
        );
        for base in [LMS, "http://gpu:4321/v1"] {
            assert_eq!(
                base_from_host(&server_address(base, LMS), LMS),
                base,
                "round trip for {base}"
            );
        }
    }

    #[test]
    fn a_server_is_named_by_host_and_explicit_port() {
        assert_eq!(
            server_label("http://127.0.0.1:1234/v1").as_deref(),
            Some("127.0.0.1:1234")
        );
        assert_eq!(
            server_label("https://lms.example.com/v1").as_deref(),
            Some("lms.example.com")
        );
        assert_eq!(
            server_label("http://[::1]:1234/v1").as_deref(),
            Some("[::1]:1234")
        );
    }

    #[test]
    fn only_an_http_url_with_a_host_has_a_name() {
        for base in [
            "http://local host:1234/v1",
            "ftp://x/v1",
            "http://:1234/v1",
            "",
        ] {
            assert_eq!(server_label(base), None, "{base:?}");
        }
    }

    #[test]
    fn an_address_that_is_no_url_is_answered_with_an_example() {
        assert_eq!(
            unusable_address("local host:1234", "http://127.0.0.1:11434"),
            Verdict::Failed(
                "local host:1234 is not an address — type one like http://127.0.0.1:11434."
                    .to_string()
            )
        );
    }

    #[test]
    fn a_template_lends_only_what_it_has() {
        assert_eq!(
            base_from_host("proxy.example", "https://api.example.com/v1"),
            "https://proxy.example/v1"
        );
        assert_eq!(
            base_from_host("gpu", "http://127.0.0.1:8080"),
            "http://gpu:8080"
        );
    }

    // ---- the connection test's verdict ----

    fn model(id: &str) -> ModelEntry {
        ModelEntry {
            id: id.to_string(),
            provider: "lmstudio".to_string(),
            display_name: id.to_string(),
            reasoning: None,
            vision: None,
            context: None,
            max_output: None,
            service_tiers: Vec::new(),
        }
    }

    fn failure(error: LlmError) -> String {
        match verdict("LM Studio", "127.0.0.1:1234", &Err(error)) {
            Verdict::Failed(text) => text,
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    fn unreachable(message: &str) -> LlmError {
        LlmError::Unreachable {
            host: "127.0.0.1:1234".to_string(),
            message: message.to_string(),
        }
    }

    #[test]
    fn a_listing_passes_with_its_count_even_when_empty() {
        assert_eq!(
            verdict(
                "LM Studio",
                "x",
                &Ok(vec![model("qwen/qwen3-8b"), model("gemma-3")])
            ),
            Verdict::Passed(2)
        );
        assert_eq!(
            verdict("LM Studio", "x", &Ok(Vec::new())),
            Verdict::Passed(0),
            "a server with nothing pulled is still a server"
        );
    }

    #[test]
    fn a_refused_connection_asks_about_the_server_process() {
        assert_eq!(
            failure(unreachable(
                "request failed: client error (Connect): tcp connect error: Connection refused (os error 111)"
            )),
            "Nothing is answering at 127.0.0.1:1234 — is LM Studio's server running?"
        );
    }

    #[test]
    fn only_a_refusal_from_this_machine_becomes_start_it_advice() {
        let refusal =
            "client error (Connect): tcp connect error: Connection refused (os error 111)";
        let hint = |base: &str| refused_advice("LM Studio", base, refusal);
        assert_eq!(
            hint("http://127.0.0.1:1234/v1").as_deref(),
            Some("Nothing is answering at 127.0.0.1:1234 — is LM Studio's server running?")
        );
        for local in ["http://localhost:1234/v1", "http://[::1]:1234/v1"] {
            assert!(hint(local).is_some(), "{local}");
        }
        assert_eq!(
            hint("http://gpu-box:1234/v1"),
            None,
            "a remote server is waited for"
        );
        assert_eq!(hint("http://127.0.0.1:1234/v1").is_some(), true);
        assert_eq!(
            refused_advice("LM Studio", "http://127.0.0.1:1234/v1", "timed out"),
            None
        );
    }

    #[test]
    fn an_unresolved_name_is_a_typo_to_check() {
        assert_eq!(
            failure(unreachable(
                "client error (Connect): dns error: failed to lookup address information: Name or service not known"
            )),
            "Could not find 127.0.0.1:1234 — check the address."
        );
    }

    #[test]
    fn a_certificate_is_the_one_failure_fixable_from_this_side() {
        let text = failure(unreachable(
            "client error (Connect): invalid peer certificate: UnknownIssuer",
        ));
        for needle in ["certificate", "self-signed", "ZEROTH_CA_FILE"] {
            assert!(text.contains(needle), "{text}");
        }
    }

    #[test]
    fn https_to_a_plain_server_says_to_drop_the_s() {
        let text = failure(unreachable(
            "client error (Connect): received corrupt message of type InvalidContentType",
        ));
        assert!(text.contains("http://"), "{text}");
    }

    #[test]
    fn a_timeout_says_nothing_answered() {
        assert!(
            failure(unreachable("client error (Connect): operation timed out"))
                .contains("did not answer in time")
        );
        assert!(
            failure(LlmError::Http("operation timed out".into()))
                .contains("did not answer in time")
        );
    }

    #[test]
    fn any_other_transport_cause_is_quoted() {
        assert_eq!(
            failure(unreachable("tcp connect error: Network is unreachable")),
            "Could not connect to 127.0.0.1:1234: tcp connect error: Network is unreachable"
        );
    }

    #[test]
    fn a_refusal_to_the_token_asks_for_one() {
        for status in [401, 403] {
            assert_eq!(
                verdict(
                    "LM Studio",
                    "127.0.0.1:1234",
                    &Err(LlmError::Api {
                        status,
                        body: r#"{"error":"Missing API token"}"#.into()
                    })
                ),
                Verdict::Unauthorized(
                    "LM Studio at 127.0.0.1:1234 wants an API token.".to_string()
                ),
                "HTTP {status}"
            );
        }
    }

    #[test]
    fn another_program_on_the_port_is_not_the_server() {
        let missing = failure(LlmError::Api {
            status: 404,
            body: "<html>Not Found</html>".into(),
        });
        assert_eq!(
            missing,
            "127.0.0.1:1234 answered, but not as LM Studio — check the address and port."
        );
        assert_eq!(
            failure(LlmError::Decode("expected value at line 1".into())),
            missing
        );
    }

    #[test]
    fn anything_else_the_server_answers_is_quoted() {
        assert_eq!(
            failure(LlmError::Api {
                status: 500,
                body: "model loader crashed".into()
            }),
            "LM Studio at 127.0.0.1:1234 answered HTTP 500: model loader crashed"
        );
    }

    // ---- a session's request refused mid-conversation ----

    #[test]
    fn a_prompt_past_the_loaded_window_says_how_to_raise_it() {
        let ask = |body: &str| {
            refusal_advice(
                "LM Studio",
                "http://127.0.0.1:1234/v1",
                "qwen/qwen3-8b",
                0,
                body,
            )
        };
        let expected = "qwen/qwen3-8b is loaded with a context window too small for this \
                        conversation — raise its context length in LM Studio, or load it with \
                        `lms load qwen/qwen3-8b --context-length 32768`, then try again.";
        assert_eq!(
            ask("The number of tokens to keep from the initial prompt is greater than the context length.")
                .as_deref(),
            Some(expected)
        );
        assert_eq!(
            ask(r#"{"error":"Trying to keep the first 5210 tokens when context the overflows. However, the model is loaded with context length of only 4096 tokens, which is not enough."}"#)
                .as_deref(),
            Some(expected)
        );
        assert_eq!(ask("Model unloaded."), None);
    }

    #[test]
    fn a_session_that_lost_its_token_is_sent_to_login() {
        for status in [401, 403] {
            assert_eq!(
                refusal_advice(
                    "LM Studio",
                    "http://127.0.0.1:1234/v1",
                    "qwen/qwen3-8b",
                    status,
                    r#"{"error":"Invalid API token"}"#,
                )
                .as_deref(),
                Some("LM Studio at 127.0.0.1:1234 wants an API token — run /login to enter it.")
            );
        }
        assert_eq!(
            refusal_advice("LM Studio", "http://127.0.0.1:1234/v1", "m", 500, "boom"),
            None
        );
    }
}
