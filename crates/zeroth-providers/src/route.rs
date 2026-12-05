//! Verified Chat Completions routes. Display identity never changes a wire ID.
use crate::reasoning::{ReasoningEffort, ReasoningSupport, ThinkingMode};

/// One configured Chat Completions address. The provider field identifies the
/// configuration, not the company that trained the model.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ChatRoute<'a> {
    pub provider: &'a str,
    pub endpoint: &'a str,
    pub model: &'a str,
}

/// A public API surface with a route-specific wire contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endpoint {
    DeepSeek,
    OpenRouter,
}

impl Endpoint {
    /// Accept only the documented bases. A similar hostname, query string,
    /// alternate port or arbitrary gateway must not inherit these rules.
    #[must_use]
    pub fn verified(base: &str) -> Option<Self> {
        match base.trim_end_matches('/') {
            "https://api.deepseek.com" => Some(Self::DeepSeek),
            "https://openrouter.ai/api/v1" => Some(Self::OpenRouter),
            _ => None,
        }
    }
}

/// Known model identities for grouping/display, not routing or replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelIdentity {
    DeepSeekV41Flash,
    DeepSeekV4Pro,
}

/// The documented capabilities of one model *on this endpoint*.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownChatModel {
    pub endpoint: Endpoint,
    pub identity: ModelIdentity,
}

impl ChatRoute<'_> {
    #[must_use]
    pub fn known_model(self) -> Option<KnownChatModel> {
        let endpoint = Endpoint::verified(self.endpoint)?;
        let identity = match (endpoint, self.model) {
            (
                Endpoint::DeepSeek,
                "deepseek-flash" | "deepseek-v4-flash" | "deepseek-v4-flash-vision-exp",
            )
            | (Endpoint::OpenRouter, "deepseek/deepseek-v4.1-flash") => {
                ModelIdentity::DeepSeekV41Flash
            }
            (Endpoint::DeepSeek, "deepseek-v4-pro")
            | (Endpoint::OpenRouter, "deepseek/deepseek-v4-pro") => ModelIdentity::DeepSeekV4Pro,
            _ => return None,
        };
        Some(KnownChatModel { endpoint, identity })
    }
}

impl KnownChatModel {
    /// These are the values we emit, not every alias a server may accept.
    #[must_use]
    pub const fn efforts(self) -> &'static [ReasoningEffort] {
        use ReasoningEffort::{High, Low, Max, XHigh};
        match (self.endpoint, self.identity) {
            (_, ModelIdentity::DeepSeekV41Flash) => &[Low, High, Max],
            (Endpoint::DeepSeek, ModelIdentity::DeepSeekV4Pro) => &[High, Max],
            (Endpoint::OpenRouter, ModelIdentity::DeepSeekV4Pro) => &[High, XHigh],
        }
    }

    #[must_use]
    pub fn reasoning(self) -> ReasoningSupport {
        ReasoningSupport {
            efforts: self.efforts().to_vec(),
            can_disable: true,
            // 不再为原生 DeepSeek 默认强制 High 档，避免简单检索也陷入重度推理。
            default_effort: None,
        }
    }

    /// Never translate an unadvertised mode into a different effort.
    #[must_use]
    pub fn wire_mode(self, mode: ThinkingMode) -> Option<ThinkingMode> {
        match mode {
            ThinkingMode::Off => Some(mode),
            ThinkingMode::Effort(effort) if self.efforts().contains(&effort) => Some(mode),
            ThinkingMode::Effort(_) | ThinkingMode::On => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ReasoningEffort::{High, Max, Medium};

    fn route<'a>(provider: &'a str, endpoint: &'a str, model: &'a str) -> ChatRoute<'a> {
        ChatRoute {
            provider,
            endpoint,
            model,
        }
    }

    #[test]
    fn aliases_group_but_never_have_the_same_route_key() {
        let direct = route("deepseek", "https://api.deepseek.com", "deepseek-flash");
        let router = route(
            "openrouter",
            "https://openrouter.ai/api/v1",
            "deepseek/deepseek-v4.1-flash",
        );
        let alias = route("deepseek", "https://api.deepseek.com", "deepseek-v4-flash");
        assert!(direct != router && direct != alias);
        assert_eq!(
            direct.known_model().unwrap().identity,
            router.known_model().unwrap().identity
        );
        assert_eq!(direct.known_model(), alias.known_model());
    }

    #[test]
    fn an_id_collision_or_lookalike_host_does_not_create_a_known_route() {
        let a = route("a", "https://a.example/v1", "deepseek-flash");
        let b = route(
            "b",
            "https://api.deepseek.com.gateway.example/v1",
            "deepseek-flash",
        );
        assert!(a != b);
        assert_eq!(a.known_model(), None);
        assert_eq!(b.known_model(), None);
        assert_eq!(Endpoint::verified("https://api.deepseek.com:8443"), None);
        assert_eq!(
            Endpoint::verified("https://api.deepseek.com?target=elsewhere"),
            None
        );
        assert_eq!(
            Endpoint::verified("https://openrouter.ai/api/v1/"),
            Some(Endpoint::OpenRouter)
        );
    }

    #[test]
    fn only_advertised_efforts_make_it_to_the_wire() {
        let direct = route("deepseek", "https://api.deepseek.com", "deepseek-flash")
            .known_model()
            .unwrap();
        let router = route(
            "openrouter",
            "https://openrouter.ai/api/v1",
            "deepseek/deepseek-v4.1-flash",
        )
        .known_model()
        .unwrap();
        assert_eq!(direct.wire_mode(ThinkingMode::Effort(Medium)), None);
        assert_eq!(router.wire_mode(ThinkingMode::Effort(Medium)), None);
        assert_eq!(direct.wire_mode(ThinkingMode::On), None);
        assert_eq!(
            direct.wire_mode(ThinkingMode::Effort(High)),
            Some(ThinkingMode::Effort(High))
        );
        assert_eq!(
            router.wire_mode(ThinkingMode::Effort(Max)),
            Some(ThinkingMode::Effort(Max))
        );
    }
}
