//! Secret handling at the tool boundary (`docs/state/secrets.md`). The kernel
//! owns the part that redacts its own permission prompts; the generic call
//! wrapper lives in [`zeroth_tools::secrets`]. That wrapper expands the
//! placeholders an executor needs, then masks what a tool streams out and what
//! it returns. This module adds prompt-side masking so the allowlist and the
//! classifier only ever see placeholders, never values.

use std::borrow::Cow;

use zeroth_model::secrets::SecretRegistry;

pub use zeroth_tools::secrets::{expand_call, redact_outcome, run_with_secrets};

/// Build a permission request from an already expanded call, masking it before
/// any reader gets a look. Target, preview body and detail line all go through
/// the store, which is why the prompt, the allowlist and the auto-mode
/// classifier see the placeholders the user approved instead of the values
/// (`llm::approval::approve_call`).
pub fn redact_request(
    secrets: &SecretRegistry,
    request: &mut crate::permission::PermissionRequest,
) {
    secrets.with(|store| {
        let detail = request.detail.as_mut();
        let texts = [&mut request.target, &mut request.body]
            .into_iter()
            .chain(detail);
        for text in texts {
            if let Cow::Owned(masked) = store.redact(text) {
                *text = masked;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroth_model::secrets::{SecretDraft, SecretStore, SecretValue};
    use zeroth_tools::{ToolCallRequest, ToolOutcome, ToolProgress};

    const PASSWORD: &str = "hunter22";
    const TOKEN: &str = "sk-live-0123456789";

    /// A registry carrying both fixed test values under their usual names.
    fn registry() -> SecretRegistry {
        let mut store = SecretStore::new();
        for (name, value) in [("ROOT_PASSWORD", PASSWORD), ("TOKEN", TOKEN)] {
            let draft = SecretDraft {
                original: None,
                name: name.into(),
                value: Some(SecretValue::new(value)),
                context: String::new(),
            };
            store.apply(&draft).unwrap();
        }
        SecretRegistry::new(store)
    }

    fn request(name: &str, arguments: &str) -> ToolCallRequest {
        ToolCallRequest {
            id: "call_1".into(),
            name: name.into(),
            arguments: arguments.into(),
        }
    }

    /// Progress reports the wrapper let through, copied into owned data so the
    /// test can compare them after the closure has returned.
    #[derive(Debug, Default, PartialEq)]
    struct Seen {
        screens: Vec<(String, String)>,
        titles: Vec<String>,
    }

    impl Seen {
        fn recorder(&mut self) -> impl FnMut(ToolProgress<'_>) + '_ {
            |progress| self.push(progress)
        }

        fn push(&mut self, progress: ToolProgress<'_>) {
            match progress {
                ToolProgress::Title(title) => self.titles.push(title.to_owned()),
                ToolProgress::Screen { settled, live } => {
                    self.screens.push((settled.to_owned(), live.to_owned()));
                }
            }
        }

        fn joined_settled(&self) -> String {
            self.screens
                .iter()
                .map(|(settled, _)| settled.as_str())
                .collect()
        }
    }

    /// Run one call through the wrapper while recording its progress. Returns
    /// the reports and the (already redacted) outcome.
    fn capture(
        secrets: Option<&SecretRegistry>,
        call: &ToolCallRequest,
        run: impl FnOnce(&ToolCallRequest, &mut dyn FnMut(ToolProgress<'_>)) -> ToolOutcome,
    ) -> (Seen, ToolOutcome) {
        let mut seen = Seen::default();
        let outcome = {
            let mut recorder = seen.recorder();
            run_with_secrets(secrets, call, &mut recorder, run)
        };
        (seen, outcome)
    }

    #[test]
    fn an_acting_tool_runs_on_the_expanded_arguments() {
        let original = request(
            "bash",
            r#"{"command":"echo <secret:ROOT_PASSWORD> | sudo -S id"}"#,
        );
        let mut ran = None;
        capture(Some(&registry()), &original, |call, _| {
            ran = Some(call.clone());
            ToolOutcome::ok("")
        });
        let ran = ran.expect("an acting tool is still run");
        let args: serde_json::Value = serde_json::from_str(&ran.arguments).unwrap();
        assert_eq!(ran.id, "call_1");
        assert_eq!(ran.name, "bash");
        assert_eq!(args["command"], "echo hunter22 | sudo -S id");
    }

    #[test]
    fn a_tool_that_shows_its_arguments_is_never_expanded() {
        let secrets = registry();
        for name in ["askuserquestion", "agent", "skill", "taskcreate"] {
            let original = request(name, r#"{"prompt":"use <secret:TOKEN>"}"#);
            let mut ran = None;
            capture(Some(&secrets), &original, |call, _| {
                ran = Some(call.clone());
                ToolOutcome::ok("")
            });
            assert_eq!(ran.unwrap(), original, "{name}");
        }
    }

    #[test]
    fn every_way_output_leaves_the_tool_is_redacted() {
        let original = request(
            "bashsend",
            r#"{"session_id":"b1","input":"<secret:ROOT_PASSWORD>"}"#,
        );
        let (seen, outcome) = capture(Some(&registry()), &original, |_, report| {
            report(ToolProgress::Title("sudo ← hunter22⏎"));
            report(ToolProgress::Screen {
                settled: "echoed hunter22\n",
                live: "token sk-live-0123456789 $ ",
            });
            ToolOutcome::error("wrong password hunter22")
                .with_context(format!("model reads {TOKEN}"))
        });
        assert!(!outcome.ok);
        assert_eq!(outcome.output, "wrong password <secret:ROOT_PASSWORD>");
        assert_eq!(
            outcome.context.as_deref(),
            Some("model reads <secret:TOKEN>")
        );
        assert_eq!(seen.titles, ["sudo ← <secret:ROOT_PASSWORD>⏎"]);
        assert_eq!(
            seen.screens,
            [(
                "echoed <secret:ROOT_PASSWORD>\n".to_string(),
                "token <secret:TOKEN> $ ".to_string()
            )]
        );
    }

    #[test]
    fn a_value_split_across_two_reports_is_still_redacted() {
        let original = request("bash", r#"{"command":"cat .env"}"#);
        let (seen, _) = capture(Some(&registry()), &original, |_, report| {
            for fragment in ["TOKEN=sk-live-01", "23456789\n"] {
                report(ToolProgress::Screen {
                    settled: fragment,
                    live: "",
                });
            }
            ToolOutcome::ok(format!("TOKEN={TOKEN}"))
        });
        assert_eq!(seen.joined_settled(), "TOKEN=<secret:TOKEN>\n");
        for (settled, live) in &seen.screens {
            // The held-back fragment rides on the live row — masked, never
            // shown as itself.
            assert!(!settled.contains("sk-live-01"), "{settled}");
            assert!(!live.contains("sk-live-01"), "{live}");
        }
    }

    #[test]
    fn a_truncated_output_masks_the_piece_of_a_value_it_cut() {
        let original = request("read", r#"{"path":"/tmp/big"}"#);
        let (_, outcome) = capture(Some(&registry()), &original, |_, _| {
            ToolOutcome::ok("…TOKEN=sk-live-012").with_truncated(true)
        });
        assert!(outcome.truncated);
        assert_eq!(outcome.output, "…TOKEN=<secret:TOKEN>");
    }

    #[test]
    fn without_secrets_the_call_passes_straight_through() {
        for secrets in [None, Some(SecretRegistry::default())] {
            let original = request("bash", r#"{"command":"echo <secret:TOKEN>"}"#);
            let mut ran = None;
            let (seen, outcome) = capture(secrets.as_ref(), &original, |call, report| {
                ran = Some(call.clone());
                report(ToolProgress::Title("t"));
                ToolOutcome::ok("out")
            });
            assert_eq!(ran.unwrap(), original);
            assert_eq!(outcome, ToolOutcome::ok("out"));
            assert_eq!(seen.titles, ["t"]);
        }
    }

    #[test]
    fn expand_call_only_rewrites_what_it_must() {
        let secrets = registry();
        let write = request(
            "write",
            r#"{"path":"/x/.env","content":"KEY=<secret:TOKEN>\n"}"#,
        );
        let expanded = expand_call(&secrets, &write)
            .unwrap()
            .expect("the placeholder is expanded");
        let args: serde_json::Value = serde_json::from_str(&expanded.arguments).unwrap();
        assert_eq!(args["content"], format!("KEY={TOKEN}\n"));

        let untouched = [
            request("write", r#"{"path":"/x","content":"plain"}"#),
            request("agent", r#"{"prompt":"<secret:TOKEN>"}"#),
            // Typed input expands at the point where the keys are read, after
            // the key notation (`llm::exec::run_session`), so a value is always
            // plain text by then.
            request(
                "bashsend",
                r#"{"session_id":"b1","input":"<secret:TOKEN><Enter>"}"#,
            ),
        ];
        for call in untouched {
            assert_eq!(expand_call(&secrets, &call), Ok(None), "{}", call.name);
        }
    }

    #[test]
    fn a_call_naming_a_secret_that_is_not_stored_is_refused_before_it_runs() {
        // Left alone, a typo reaches the tool as literal text: typed at a
        // password prompt, sent as a bearer token, or written into a config
        // file that then looks finished (docs/state/secrets.md).
        let slips = [
            request(
                "bash",
                r#"{"command":"curl -H 'Authorization: Bearer <secret:TOKN>' x"}"#,
            ),
            request(
                "bashsend",
                r#"{"session_id":"b1","input":"<secret:ROOT_PASWORD>\n"}"#,
            ),
            request(
                "write",
                r#"{"path":"/x/.env","content":"KEY=<secret:API_KEY>\n"}"#,
            ),
        ];
        for original in slips {
            let mut ran = false;
            let (_, outcome) = capture(Some(&registry()), &original, |_, _| {
                ran = true;
                ToolOutcome::ok("")
            });
            assert!(!ran, "{} ran", original.name);
            let refusal = outcome.output;
            assert!(!outcome.ok, "{}", original.name);
            assert!(
                refusal.starts_with("Not run: <secret:")
                    && refusal.contains("Stored: <secret:ROOT_PASSWORD>, <secret:TOKEN>."),
                "{refusal}"
            );
            assert_eq!(expand_call(&registry(), &original), Err(refusal));
        }
    }

    #[test]
    fn a_tool_that_shows_its_arguments_is_never_refused_either() {
        // These placeholders are text meant for a person or another model,
        // never a value waiting to be filled in — nothing to refuse.
        let original = request("agent", r#"{"prompt":"log in with <secret:NOT_STORED>"}"#);
        let mut ran = None;
        run_with_secrets(Some(&registry()), &original, &mut |_| {}, |call, _| {
            ran = Some(call.clone());
            ToolOutcome::ok("")
        });
        assert_eq!(ran.unwrap(), original);
    }
}
