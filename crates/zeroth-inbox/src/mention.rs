//! Finding `@code` in an issue body (`docs/integrations/github-inbox.md` §1).
//!
//! A regular expression over the whole body would route every example: the
//! `@name` inside a fenced code block, inside a quote that replies to someone
//! else's request, or inside an inline code span. So the body goes through the
//! repository's own Markdown block parser and only the prose survives:
//!
//! - [`Block::Code`] — fenced and indented — is dropped whole;
//! - a block-quoted line inside a prose run is dropped line by line;
//! - inline `` `code` `` spans are dropped, while emphasis and link **text**
//!   are still read (`` **@code** do it `` routes; `` `@code` `` does not).
//!
//! Matching is exact and case-sensitive: the codename is a local string, not a
//! GitHub account, and `@Code` is a different token from `@code`. The `@` must
//! stand on its own — preceded by whitespace, punctuation or the start of the
//! text, and followed by a non-word character — so `me@example.com` and
//! `@code2` never match.

use zeroth_text::markdown::{Block, Inline, block_quote, parse_blocks, parse_inline};

/// The configured codename without a leading `@`, or `None` when it is empty.
///
/// The touter is allowed to store either `zeroth` or `@zeroth`; an empty
/// codename must never match, or every bare `@` in a body would become a task.
fn codename(code: &str) -> Option<&str> {
    let code = code.trim();
    let code = code.strip_prefix('@').unwrap_or(code);
    (!code.is_empty()).then_some(code)
}

/// Does `body` carry `@code` as a task mention?
///
/// This is the discovery predicate: it says "this issue is addressed to this
/// machine", not "run it". Authorization stays on this machine.
#[must_use]
pub fn mentions(body: &str, code: &str) -> bool {
    let Some(code) = codename(code) else {
        return false;
    };
    parse_blocks(body).iter().any(|block| match block {
        Block::Code { .. } => false,
        Block::Prose(text) => text
            .split('\n')
            .filter(|line| block_quote(line).is_none())
            .any(|line| line_mentions(line, code)),
    })
}

/// Should this issue-list entry enter the inbox at all?
///
/// The `issues` endpoint returns pull requests too, and they carry a
/// `pull_request` field; a PR body that says `@code` is not a task.
#[must_use]
pub fn wants_task(body: &str, is_pull_request: bool, code: &str) -> bool {
    !is_pull_request && mentions(body, code)
}

/// `@code` appears in one prose line, outside inline code spans.
fn line_mentions(line: &str, code: &str) -> bool {
    let nodes = parse_inline(line);
    let mut text = Vec::new();
    collect_text(&nodes, &mut text);
    text.into_iter().any(|span| span_mentions(span, code))
}

/// Text nodes of `nodes`, descending into emphasis and link text; inline code,
/// image alt text and autolinks' visible text are literal and skipped.
fn collect_text<'a>(nodes: &'a [Inline], out: &mut Vec<&'a str>) {
    for node in nodes {
        match node {
            Inline::Text(text) => out.push(text),
            Inline::Bold(inner) | Inline::Italic(inner) | Inline::Strike(inner) => {
                collect_text(inner, out);
            }
            Inline::Link { text, .. } => collect_text(text, out),
            Inline::Code(_) | Inline::Image { .. } | Inline::Url { .. } => {}
        }
    }
}

/// `@code` with a token boundary on both sides, inside one text span.
fn span_mentions(span: &str, code: &str) -> bool {
    for (at, _) in span.match_indices('@') {
        let before = span[..at].chars().next_back();
        if before.is_some_and(is_word_char) {
            continue;
        }
        let Some(rest) = span[at + 1..].strip_prefix(code) else {
            continue;
        };
        if !rest.chars().next().is_some_and(is_word_char) {
            return true;
        }
    }
    false
}

/// Characters that continue a mention: a following (or preceding) one means
/// the `@` is part of a longer token, such as an email address.
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_paragraph_mention_routes() {
        assert!(mentions("Please @zeroth add the flag.", "zeroth"));
        assert!(mentions("@zeroth", "@zeroth"), "the local @ is optional");
        assert!(mentions("(@zeroth)", "zeroth"));
        assert!(mentions("@zeroth.", "zeroth"));
        assert!(mentions("**@zeroth** do it", "zeroth"));
        assert!(mentions("[ask @zeroth](https://x)", "zeroth"));
    }

    #[test]
    fn a_fenced_or_indented_code_block_does_not() {
        let fenced = "Example:\n\n```\n@zeroth build it\n```\n";
        assert!(!mentions(fenced, "zeroth"));
        let tildes = "~~~text\n@zeroth\n~~~\n";
        assert!(!mentions(tildes, "zeroth"));
        // Four spaces after a blank line are CommonMark indented code.
        let indented = "Example:\n\n    @zeroth build it\n";
        assert!(!mentions(indented, "zeroth"));
    }

    #[test]
    fn a_quote_or_inline_code_does_not() {
        assert!(!mentions("> @zeroth, please rebase\n", "zeroth"));
        assert!(!mentions("Run `@zeroth now` first.\n", "zeroth"));
        assert!(!mentions("``@zeroth``\n", "zeroth"));
        // A quote line in the middle of a paragraph is skipped alone; the
        // ordinary line beside it still routes.
        assert!(mentions("> quoted @other\n\n@zeroth yes\n", "zeroth"));
    }

    #[test]
    fn a_longer_token_never_matches() {
        assert!(!mentions("mail me@example.com", "example"), "email");
        assert!(!mentions("@zeroth2", "zeroth"));
        assert!(!mentions("@zeroth-x", "zeroth"));
        assert!(!mentions("x@zeroth", "zeroth"));
        assert!(!mentions("@Zeroth", "zeroth"), "exact, not folded");
    }

    #[test]
    fn an_empty_codename_never_matches() {
        assert!(!mentions("@ anything @", ""));
        assert!(!mentions("@ anything @", " @ "));
    }

    #[test]
    fn a_pull_request_is_never_a_task() {
        assert!(!wants_task("@zeroth please", true, "zeroth"));
        assert!(wants_task("@zeroth please", false, "zeroth"));
        assert!(!wants_task("no mention", false, "zeroth"));
    }
}
