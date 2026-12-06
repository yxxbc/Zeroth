//! Checks the `--help` page, the `[PROMPT]` grammar's failures and the version
//! line (documented in `docs/cli/cli.md`) by executing the **real binary** —
//! cargo exposes it as `CARGO_BIN_EXE_zeroth`, the same trick `detached_exec.rs`
//! uses. Everything here is offline and deterministic: each invocation prints
//! and exits before the terminal starts, and the pipes cargo attaches are the
//! non-terminal streams for which the colour rule has to emit plain text.

use std::path::PathBuf;
use std::process::Command;

use zeroth::cli::{self, HelpPage, HelpStyle};

/// One finished invocation, with its streams already decoded.
struct Invocation {
    code: Option<i32>,
    out: String,
    err: String,
}

impl Invocation {
    fn passed(&self) -> bool {
        self.code == Some(0)
    }
}

/// The binary cargo built for this test target.
fn binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_zeroth"))
}

/// Execute `zeroth …` with all three standard streams piped.
fn invoke(args: &[&str]) -> Invocation {
    let finished = Command::new(binary())
        .args(args)
        // These code paths never open the sessions directory, but a bogus
        // config home keeps them away from the developer's own either way.
        .env(
            "ZEROTH_CONFIG_DIR",
            std::env::temp_dir().join("zeroth-cli-help-tests"),
        )
        .env_remove("NO_COLOR")
        .output()
        .expect("the binary starts");
    Invocation {
        code: finished.status.code(),
        out: String::from_utf8_lossy(&finished.stdout).into_owned(),
        err: String::from_utf8_lossy(&finished.stderr).into_owned(),
    }
}

/// The main help page as the CLI module renders it for a pipe.
fn plain_main_help() -> String {
    format!("{}\n", cli::help(HelpPage::Main, HelpStyle::Plain))
}

#[test]
fn version_is_the_binary_name_and_package_version() {
    let call = invoke(&["--version"]);
    assert!(call.passed(), "{}", call.err);
    assert_eq!(call.out, format!("zeroth {}\n", env!("CARGO_PKG_VERSION")));
}

#[test]
fn piped_help_is_the_plain_main_page_byte_for_byte() {
    for flag in ["--help", "-h"] {
        let call = invoke(&[flag]);
        assert!(call.passed(), "{}", call.err);
        // `println!` adds the single trailing newline; a pipe gets no escapes.
        assert_eq!(call.out, plain_main_help());
        assert!(
            !call.out.contains('\x1b'),
            "a pipe must not receive escapes"
        );
        assert!(call.err.is_empty(), "{}", call.err);
    }
}

#[test]
fn help_opens_on_the_product_name_and_mentions_the_prompt() {
    let text = invoke(&["--help"]).out;
    assert_eq!(text.lines().next(), Some(zeroth::APP_NAME));
    for expected in [
        "Usage: zeroth [OPTIONS] [PROMPT]",
        "\nArguments:\n  [PROMPT]",
        "\nCommands:\n  update",
        "\nOptions:\n  -c, --continue",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in {text}");
    }
    assert!(!text.contains("mcp"), "{text}");
}

#[test]
fn mcp_before_help_is_read_as_a_prompt_not_a_subcommand() {
    let call = invoke(&["mcp", "--help"]);
    assert!(call.passed(), "{}", call.err);
    assert_eq!(call.out, plain_main_help());
    assert_eq!(call.out.lines().next(), Some(zeroth::APP_NAME));
}

#[test]
fn an_unknown_flag_is_the_clap_trailer_on_stderr_and_exits_two() {
    let call = invoke(&["--frobnicate"]);
    assert_eq!(call.code, Some(2));
    assert!(call.out.is_empty(), "stdout stays empty: {}", call.out);
    assert_eq!(
        call.err,
        format!(
            "{}\n",
            cli::usage_error(
                HelpPage::Main,
                "unrecognized argument: --frobnicate",
                HelpStyle::Plain
            )
        )
    );
    assert!(call.err.starts_with("error: "), "{}", call.err);
    assert!(
        call.err.contains("\nUsage: zeroth [OPTIONS] [PROMPT]\n"),
        "{}",
        call.err
    );
    assert!(
        call.err.ends_with("For more information, try '--help'.\n"),
        "{}",
        call.err
    );
    assert!(
        !call.err.contains('\x1b'),
        "a pipe must not receive escapes"
    );
}

#[test]
fn two_positionals_get_the_quote_hint_for_the_second() {
    let call = invoke(&["fix", "the bug"]);
    assert_eq!(call.code, Some(2));
    assert!(
        call.err.contains("error: unexpected argument: the bug"),
        "{}",
        call.err
    );
    assert!(call.err.contains("quote the prompt"), "{}", call.err);
}

#[test]
fn a_prompt_alongside_the_bare_picker_is_refused() {
    let call = invoke(&["fix it", "--resume"]);
    assert_eq!(call.code, Some(2));
    assert!(
        call.err.contains("error: --resume needs a session id"),
        "{}",
        call.err
    );
    assert!(call.err.contains("--continue"), "{}", call.err);
}

#[test]
fn an_all_whitespace_prompt_is_refused() {
    let call = invoke(&["   "]);
    assert_eq!(call.code, Some(2));
    assert!(
        call.err.contains("error: the prompt is empty"),
        "{}",
        call.err
    );
}

#[test]
fn retired_mcp_subcommands_obey_the_ordinary_prompt_grammar() {
    let call = invoke(&["mcp", "add"]);
    assert_eq!(call.code, Some(2));
    assert_eq!(
        call.err,
        format!(
            "{}\n",
            cli::usage_error(
                HelpPage::Main,
                "unexpected argument: add (quote the prompt so the shell passes it as one argument)",
                HelpStyle::Plain
            )
        )
    );
}
