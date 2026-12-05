//! What a request authenticates with, and where it goes — the one seam every
//! outbound call resolves through, whatever the provider's [`AuthScheme`].
//!
//! Two schemes exist: a **pasted key** and a **key a local server accepts but
//! does not require**. Both ride as `Authorization: Bearer` — except on
//! Anthropic's Messages API, which takes a key on `x-api-key` and refuses a
//! request carrying both that and a bearer. That is a property of the
//! (scheme, wire format) *pair*, which is why it is decided here rather than
//! by either alone.
//!
//! See `docs/providers/llm.md` and `docs/providers/local-models.md`.

use super::Result;
use crate::config::{AuthScheme, ModelConfig, WireApi};

/// How one request authenticates itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestAuth {
    /// The `Authorization: Bearer` value, when there is one. `None` for a
    /// provider that has no key configured — the `/model` picker builds
    /// configs for those, and a request is simply not made.
    pub bearer: Option<String>,
    /// A base URL that **outranks** the configured one. No shipped provider
    /// sets it; it stays in the shape so a key store can name a host without
    /// rewriting the provider file.
    pub base: Option<String>,
    /// Headers the credential itself implies. Merged on top of the provider's
    /// static `extra_headers`.
    pub headers: Vec<(String, String)>,
}

impl RequestAuth {
    /// The plain case: a stored key, the configured base, nothing implied.
    fn key(api_key: Option<String>) -> Self {
        Self {
            bearer: api_key,
            base: None,
            headers: Vec::new(),
        }
    }

    /// A pasted key that rides a **header of its own** rather than
    /// `Authorization: Bearer`. Anthropic's Messages API takes an API key as
    /// `x-api-key` and reserves the bearer for a second kind of credential —
    /// sending both is refused outright, so the two are alternatives.
    fn keyed_header(name: &str, api_key: Option<String>) -> Self {
        let headers = api_key
            .filter(|k| !k.is_empty())
            .map(|key| vec![(name.to_string(), key)])
            .unwrap_or_default();
        Self {
            bearer: None,
            base: None,
            headers,
        }
    }
}

/// How a request to `cfg`'s provider authenticates itself.
///
/// A provider with no key configured resolves to an empty [`RequestAuth`]
/// rather than failing: the `/model` picker builds configs for providers that
/// are not signed in to, and a fetch there must not error.
///
/// # Errors
/// A credential-store read failure stops the request before any credential is
/// sent.
pub fn request_auth(cfg: &ModelConfig) -> Result<RequestAuth> {
    crate::keystore::ensure_connection_enabled(&cfg.provider_id)?;
    Ok(match cfg.auth {
        // The Messages API is the one wire format whose key is not a bearer.
        // It is the *pair* that decides, not either half: an Anthropic key
        // reaching a chat-completions shim is still a bearer, and an OpenAI
        // key never becomes an `x-api-key`.
        AuthScheme::ApiKey if cfg.wire_api == WireApi::Anthropic => {
            RequestAuth::keyed_header("x-api-key", cfg.api_key.clone())
        }
        // A key that is optional rides exactly as a required one does when
        // it is there — and, unlike a required one, its absence is not a
        // request that cannot be made (`docs/providers/ollama.md`).
        AuthScheme::ApiKey | AuthScheme::OptionalKey => RequestAuth::key(cfg.api_key.clone()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_api_key_provider_resolves_to_its_stored_key_with_no_io() {
        let mut cfg = ModelConfig::fallback();
        cfg.api_key = Some("sk-test".to_string());
        let auth = request_auth(&cfg).unwrap();
        assert_eq!(auth.bearer.as_deref(), Some("sk-test"));
        assert_eq!(auth.base, None, "the configured base stands");
        assert!(auth.headers.is_empty(), "a key implies no identity");
    }

    #[test]
    fn an_anthropic_key_rides_x_api_key_rather_than_a_bearer() {
        // The Messages API reserves `Authorization` for another credential
        // kind and refuses a request that sends both.
        let mut cfg = ModelConfig::fallback();
        cfg.wire_api = crate::config::WireApi::Anthropic;
        cfg.api_key = Some("sk-ant-test".to_string());
        let auth = request_auth(&cfg).unwrap();
        assert_eq!(auth.bearer, None, "never both");
        assert_eq!(
            auth.headers,
            vec![("x-api-key".to_string(), "sk-ant-test".to_string())]
        );
        // The pair decides: the same key on a chat-completions provider is a
        // bearer exactly as it always was.
        cfg.wire_api = crate::config::WireApi::Chat;
        let auth = request_auth(&cfg).unwrap();
        assert_eq!(auth.bearer.as_deref(), Some("sk-ant-test"));
        assert!(auth.headers.is_empty());
    }

    #[test]
    fn an_anthropic_provider_with_no_key_sends_no_header_at_all() {
        // An empty `x-api-key` is a *different* (invalid) credential than
        // none — the `/model` picker builds configs for unkeyed providers.
        let mut cfg = ModelConfig::fallback();
        cfg.wire_api = crate::config::WireApi::Anthropic;
        cfg.api_key = None;
        assert_eq!(request_auth(&cfg).unwrap(), RequestAuth::default());
        cfg.api_key = Some(String::new());
        assert_eq!(request_auth(&cfg).unwrap(), RequestAuth::default());
    }
}
