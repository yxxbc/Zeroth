//! 工具边界上的密钥处理（`docs/state/secrets.md`）：kernel 自己负责的权限请求
//! 脱敏，建立在 [`zeroth_tools::secrets`] 的通用调用包装之上。包装层为执行器展开
//! 工具的占位符，并对它流式输出和返回的内容做脱敏；本模块补上提示词自身的脱敏，
//! 让允许清单和分类器读到的是占位符而不是明文。

use std::borrow::Cow;

use zeroth_model::secrets::SecretRegistry;

pub use zeroth_tools::secrets::{expand_call, redact_outcome, run_with_secrets};

/// 用展开后的调用构造权限请求，并在任何人读取之前先脱敏：目标、预览正文和详情行
/// 都处理——于是提示词、允许清单和自动模式分类器看到的都是用户批准过的占位符，
/// 而不是值（`llm::approval::approve_call`）。
pub fn redact_request(
    secrets: &SecretRegistry,
    request: &mut crate::permission::PermissionRequest,
) {
    secrets.with(|store| {
        let detail = request.detail.as_mut();
        let fields = [&mut request.target, &mut request.body]
            .into_iter()
            .chain(detail);
        for text in fields {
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

    fn secrets() -> SecretRegistry {
        let mut store = SecretStore::new();
        for (name, value) in [("ROOT_PASSWORD", PASSWORD), ("TOKEN", TOKEN)] {
            store
                .apply(&SecretDraft {
                    original: None,
                    name: name.into(),
                    value: Some(SecretValue::new(value)),
                    context: String::new(),
                })
                .unwrap();
        }
        SecretRegistry::new(store)
    }

    fn call(name: &str, arguments: &str) -> ToolCallRequest {
        ToolCallRequest {
            id: "call_1".into(),
            name: name.into(),
            arguments: arguments.into(),
        }
    }

    /// `run_with_secrets` 放行的每一条进度报告，转为自有数据。
    #[derive(Debug, Default, PartialEq)]
    struct Seen {
        screens: Vec<(String, String)>,
        titles: Vec<String>,
    }

    fn sink(seen: &mut Seen) -> impl FnMut(ToolProgress<'_>) + '_ {
        move |progress| match progress {
            ToolProgress::Screen { settled, live } => {
                seen.screens.push((settled.to_string(), live.to_string()));
            }
            ToolProgress::Title(title) => seen.titles.push(title.to_string()),
        }
    }

    /// 跑一次调用并同时收集进度报告，省得每个测试都重复搭管道。
    fn capture(
        secrets: Option<&SecretRegistry>,
        call: &ToolCallRequest,
        run: impl FnOnce(&ToolCallRequest, &mut dyn FnMut(ToolProgress<'_>)) -> ToolOutcome,
    ) -> (Seen, ToolOutcome) {
        let mut seen = Seen::default();
        let outcome = run_with_secrets(secrets, call, &mut sink(&mut seen), run);
        (seen, outcome)
    }

    #[test]
    fn an_acting_tool_runs_on_the_expanded_arguments() {
        let secrets = secrets();
        let original = call(
            "bash",
            r#"{"command":"echo <secret:ROOT_PASSWORD> | sudo -S id"}"#,
        );
        let mut seen = Seen::default();
        let mut ran = None;
        run_with_secrets(
            Some(&secrets),
            &original,
            &mut sink(&mut seen),
            |call, _| {
                ran = Some(call.clone());
                ToolOutcome::ok("")
            },
        );
        let ran = ran.unwrap();
        let args: serde_json::Value = serde_json::from_str(&ran.arguments).unwrap();
        assert_eq!(args["command"], "echo hunter22 | sudo -S id");
        assert_eq!(ran.id, "call_1");
        assert_eq!(ran.name, "bash");
    }

    #[test]
    fn a_tool_that_shows_its_arguments_is_never_expanded() {
        let secrets = secrets();
        for name in ["askuserquestion", "agent", "skill", "taskcreate"] {
            let original = call(name, r#"{"prompt":"use <secret:TOKEN>"}"#);
            let mut ran = None;
            let _ = capture(Some(&secrets), &original, |call, _| {
                ran = Some(call.clone());
                ToolOutcome::ok("")
            });
            assert_eq!(ran.unwrap(), original, "{name}");
        }
    }

    #[test]
    fn every_way_output_leaves_the_tool_is_redacted() {
        let secrets = secrets();
        let original = call(
            "bashsend",
            r#"{"session_id":"b1","input":"<secret:ROOT_PASSWORD>"}"#,
        );
        let (seen, outcome) = capture(Some(&secrets), &original, |_, on_output| {
            on_output(ToolProgress::Title("sudo ← hunter22⏎"));
            on_output(ToolProgress::Screen {
                settled: "echoed hunter22\n",
                live: "token sk-live-0123456789 $ ",
            });
            ToolOutcome::error("wrong password hunter22")
                .with_context(format!("model reads {TOKEN}"))
        });
        assert_eq!(seen.titles, ["sudo ← <secret:ROOT_PASSWORD>⏎"]);
        assert_eq!(
            seen.screens,
            [(
                "echoed <secret:ROOT_PASSWORD>\n".to_string(),
                "token <secret:TOKEN> $ ".to_string()
            )]
        );
        assert_eq!(outcome.output, "wrong password <secret:ROOT_PASSWORD>");
        assert_eq!(
            outcome.context.as_deref(),
            Some("model reads <secret:TOKEN>")
        );
        assert!(!outcome.ok);
    }

    #[test]
    fn a_value_split_across_two_reports_is_still_redacted() {
        let secrets = secrets();
        let original = call("bash", r#"{"command":"cat .env"}"#);
        let (seen, _) = capture(Some(&secrets), &original, |_, on_output| {
            on_output(ToolProgress::Screen {
                settled: "TOKEN=sk-live-01",
                live: "",
            });
            on_output(ToolProgress::Screen {
                settled: "23456789\n",
                live: "",
            });
            ToolOutcome::ok(format!("TOKEN={TOKEN}"))
        });
        let settled: String = seen.screens.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(settled, "TOKEN=<secret:TOKEN>\n");
        for (settled, live) in &seen.screens {
            assert!(!settled.contains("sk-live-01"), "{settled}");
            // 暂扣的片段会挂在 live 行上——打码显示，绝不外泄。
            assert!(!live.contains("sk-live-01"), "{live}");
        }
    }

    #[test]
    fn a_truncated_output_masks_the_piece_of_a_value_it_cut() {
        let secrets = secrets();
        let original = call("read", r#"{"path":"/tmp/big"}"#);
        let (_, outcome) = capture(Some(&secrets), &original, |_, _| {
            ToolOutcome::ok("…TOKEN=sk-live-012").with_truncated(true)
        });
        assert_eq!(outcome.output, "…TOKEN=<secret:TOKEN>");
        assert!(outcome.truncated);
    }

    #[test]
    fn without_secrets_the_call_passes_straight_through() {
        let original = call("bash", r#"{"command":"echo <secret:TOKEN>"}"#);
        for secrets in [None, Some(SecretRegistry::default())] {
            let mut ran = None;
            let mut seen = Seen::default();
            let outcome = run_with_secrets(
                secrets.as_ref(),
                &original,
                &mut sink(&mut seen),
                |call, on_output| {
                    ran = Some(call.clone());
                    on_output(ToolProgress::Title("t"));
                    ToolOutcome::ok("out")
                },
            );
            assert_eq!(ran.unwrap(), original);
            assert_eq!(outcome, ToolOutcome::ok("out"));
            assert_eq!(seen.titles, ["t"]);
        }
    }

    #[test]
    fn expand_call_only_rewrites_what_it_must() {
        let secrets = secrets();
        let expanded = expand_call(
            &secrets,
            &call(
                "write",
                r#"{"path":"/x/.env","content":"KEY=<secret:TOKEN>\n"}"#,
            ),
        )
        .unwrap()
        .unwrap();
        let args: serde_json::Value = serde_json::from_str(&expanded.arguments).unwrap();
        assert_eq!(args["content"], format!("KEY={TOKEN}\n"));
        assert_eq!(
            expand_call(
                &secrets,
                &call("write", r#"{"path":"/x","content":"plain"}"#)
            ),
            Ok(None)
        );
        assert_eq!(
            expand_call(&secrets, &call("agent", r#"{"prompt":"<secret:TOKEN>"}"#)),
            Ok(None)
        );
        // 键入式输入在键入处展开（读完按键记法之后），所以值永远是纯文本
        // （`llm::exec::run_session`）。
        assert_eq!(
            expand_call(
                &secrets,
                &call(
                    "bashsend",
                    r#"{"session_id":"b1","input":"<secret:TOKEN><Enter>"}"#
                )
            ),
            Ok(None)
        );
    }

    #[test]
    fn a_call_naming_a_secret_that_is_not_stored_is_refused_before_it_runs() {
        // 若照原样运行，一处笔误就会以字面文本抵达工具——在密码提示处被键入、
        // 当作 bearer token 发出、写进配置文件后看起来还一切正常
        // （docs/state/secrets.md）。
        let secrets = secrets();
        let slips = [
            call(
                "bash",
                r#"{"command":"curl -H 'Authorization: Bearer <secret:TOKN>' x"}"#,
            ),
            call(
                "bashsend",
                r#"{"session_id":"b1","input":"<secret:ROOT_PASWORD>\n"}"#,
            ),
            call(
                "write",
                r#"{"path":"/x/.env","content":"KEY=<secret:API_KEY>\n"}"#,
            ),
        ];
        for original in slips {
            let mut ran = false;
            let (_, outcome) = capture(Some(&secrets), &original, |_, _| {
                ran = true;
                ToolOutcome::ok("")
            });
            assert!(!ran, "{} ran", original.name);
            assert!(!outcome.ok, "{}", original.name);
            assert!(
                outcome.output.starts_with("Not run: <secret:")
                    && outcome
                        .output
                        .contains("Stored: <secret:ROOT_PASSWORD>, <secret:TOKEN>."),
                "{}",
                outcome.output
            );
            assert_eq!(expand_call(&secrets, &original), Err(outcome.output));
        }
    }

    #[test]
    fn a_tool_that_shows_its_arguments_is_never_refused_either() {
        // 它的占位符是给人或另一个模型看的文本，从来不是待填充的值——因此没有
        // 什么可拒绝的。
        let secrets = secrets();
        let original = call("agent", r#"{"prompt":"log in with <secret:NOT_STORED>"}"#);
        let mut ran = None;
        run_with_secrets(Some(&secrets), &original, &mut |_| {}, |call, _| {
            ran = Some(call.clone());
            ToolOutcome::ok("")
        });
        assert_eq!(ran.unwrap(), original);
    }
}
