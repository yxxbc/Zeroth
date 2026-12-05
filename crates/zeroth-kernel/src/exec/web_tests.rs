//! 执行器接缝处的两个 web 工具：模型读到什么，以及什么都没配置时
//! 会发生什么。遍历本身在它所在的地方测试（`src/web/walk/tests.rs`），
//! 传输层由 loopback 测试套件测试；这里测的是它们之间的接线。

use super::*;
use zeroth_web::web::walk::Search;

fn search() -> std::sync::Arc<Search> {
    let rules = zeroth_web::web::rules::parse_rules(
        include_str!("../../../../web.toml"),
        std::path::Path::new("web.toml"),
    )
    .expect("the shipped file parses");
    std::sync::Arc::new(Search::new(rules))
}

fn call(name: &str, args: &str) -> ToolCallRequest {
    ToolCallRequest {
        id: "c".to_string(),
        name: name.to_string(),
        arguments: args.to_string(),
    }
}

fn run(name: &str, args: &str, with: bool) -> ToolOutcome {
    let mut executor = RealToolExecutor::new();
    if with {
        executor = executor.with_web(search());
    }
    executor.execute(&call(name, args), &CancelToken::new(), &mut |_| {})
}

#[test]
fn both_web_tools_are_refused_with_a_reason_when_nothing_is_configured() {
    // 那个会话里也不会提供 spec（`with_web`），所以这里是那层保障的
    // 又一道保险——重放的调用仍然能作答。
    for (name, args) in [
        (zeroth_tools::WEB_SEARCH_TOOL, r#"{"query":"q"}"#),
        (zeroth_tools::WEB_FETCH_TOOL, r#"{"url":"https://a.test/"}"#),
    ] {
        let outcome = run(name, args, false);
        assert!(!outcome.ok, "{name} should refuse");
        assert!(
            outcome.output.contains("not configured"),
            "{name}: {}",
            outcome.output
        );
    }
}

#[test]
fn an_empty_query_or_url_is_refused_before_any_source_is_asked() {
    let search = run(zeroth_tools::WEB_SEARCH_TOOL, r#"{"query":"  "}"#, true);
    assert!(!search.ok);
    assert!(search.output.contains("needs a query"), "{}", search.output);

    let fetch = run(zeroth_tools::WEB_FETCH_TOOL, r#"{"url":""}"#, true);
    assert!(!fetch.ok);
    assert!(fetch.output.contains("needs a url"), "{}", fetch.output);
}

#[test]
fn malformed_arguments_read_as_the_usual_argument_error() {
    let outcome = run(zeroth_tools::WEB_SEARCH_TOOL, "{not json", true);
    assert!(!outcome.ok);
    assert!(
        outcome.output.contains("invalid tool arguments"),
        "{}",
        outcome.output
    );
}

#[test]
fn a_fetch_of_a_private_address_is_refused_before_a_request_exists() {
    // 门控属于边界层，而这是执行器确实会咨询它的最短证明：
    // 这个 URL 不会打开任何套接字。
    let outcome = run(
        zeroth_tools::WEB_FETCH_TOOL,
        r#"{"url":"http://127.0.0.1:9/secret"}"#,
        true,
    );
    assert!(!outcome.ok);
    assert!(
        outcome.output.contains("loopback") || outcome.output.contains("127.0.0.1"),
        "{}",
        outcome.output
    );
}

#[test]
fn a_fetch_of_a_non_http_scheme_is_refused_by_name() {
    let outcome = run(
        zeroth_tools::WEB_FETCH_TOOL,
        r#"{"url":"file:///etc/passwd"}"#,
        true,
    );
    assert!(!outcome.ok);
    assert!(
        outcome.output.contains("only http and https"),
        "{}",
        outcome.output
    );
}
#[test]
fn write_and_edit_refuse_symlink_targets() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let link = dir.path().join("link.txt");
    std::os::unix::fs::symlink(outside.path().join("secret.txt"), &link).unwrap();
    let outcome = zeroth_tools_file::run_write(
        &serde_json::json!({"path": link, "content": "x"}).to_string(),
    );
    assert!(!outcome.ok, "{outcome:?}");
    assert!(outcome.output.contains("symlink"), "{outcome:?}");
    let dangling = dir.path().join("dangling");
    std::os::unix::fs::symlink(outside.path().join("missing"), &dangling).unwrap();
    let outcome = zeroth_tools_file::run_write(
        &serde_json::json!({"path": dangling, "content": "x"}).to_string(),
    );
    assert!(!outcome.ok, "a dangling link is refused too: {outcome:?}");
}
