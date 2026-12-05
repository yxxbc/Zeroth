//! dummy 的固定回复与推流原语。

use super::super::dummy::script::{HANDOFF, reply_parts};
use super::*;

#[test]
fn dummy_response_is_non_empty() {
    assert!(!dummy_response("hello").is_empty());
}

#[test]
fn the_offline_demo_reply_follows_the_active_language() {
    // dummy 的第一条回答就是新用户的第一屏，所以它说 `ZEROTH_LANG`/locale
    // 选中的那门语言。
    let zh = crate::i18n::with_lang(crate::i18n::Lang::Zh, || dummy_response("hello"));
    for needle in ["内置的演示后端", "/login"] {
        assert!(zh.contains(needle), "{needle:?} missing: {zh}");
    }
    let en = crate::i18n::with_lang(crate::i18n::Lang::En, || dummy_response("hello"));
    assert!(en.contains("built-in demo backend"), "{en}");
}

#[test]
fn dummy_response_is_deterministic() {
    assert_eq!(dummy_response("hello"), dummy_response("hello"));
}

#[test]
fn chunks_concatenate_back_to_the_original_text() {
    let text = "The quick brown fox jumps over the lazy dog.";
    assert_eq!(chunks(text).concat(), text);
}

#[test]
fn chunks_splits_multi_word_text_into_several_pieces() {
    assert!(chunks("one two three").len() > 1);
}

#[test]
fn chunks_of_empty_text_is_empty() {
    assert!(chunks("").is_empty());
}

#[test]
fn every_dummy_response_chunks_round_trip() {
    // 防的是一条没法忠实推流的回复。
    for prompt in ["", "a", "tell me a story", "what is ratatui?"] {
        let response = dummy_response(prompt);
        assert_eq!(chunks(&response).concat(), response, "{prompt:?}");
    }
}

/// 覆盖每个长度档的 prompt，好让这趟走遍整个轮换
/// （`dummy_response` 按 `chars().count() % DEMO_REPLIES.len()` 取）。
const EVERY_REPLY: &[&str] = &["", "a", "ab", "abc", "abcd", "abcde"];

#[test]
fn every_demo_reply_points_the_user_at_login_and_model() {
    // dummy 是首次运行会遇到的东西，它的全部职责就是把用户交到真模型手上：
    // 每条固定回复都要提 `/login`（存 provider 的 key）与 `/model`（挑一个）。
    for prompt in EVERY_REPLY {
        let reply = dummy_response(prompt);
        for command in ["/login", "/model"] {
            assert!(
                reply.contains(command),
                "the reply for {prompt:?} never mentions {command}: {reply}"
            );
        }
    }
}

#[test]
fn every_demo_reply_splits_into_two_streamable_parts() {
    // 工具回合把回复分两段推：干活之前、干活之后；`flush_streaming_segment`
    // 让每段成为独立的历史消息。所以切点必须在**空行**上，绝不在段落中间
    // ——列表或围栏代码块被劈开会渲染成两个破块。分隔符留在第一段，两段拼
    // 起来仍是整条回复（`turn_events` 的 chunks 必须能复现它）。
    for prompt in EVERY_REPLY {
        let reply = dummy_response(prompt);
        let (opening, closing) = reply_parts(&reply);
        assert!(!opening.trim().is_empty(), "{prompt:?} has no opening");
        assert!(!closing.trim().is_empty(), "{prompt:?} has no closing");
        assert_eq!(
            format!("{opening}{closing}"),
            reply,
            "the parts of {prompt:?} don't reconstruct the reply"
        );
        assert!(
            opening.ends_with("\n\n"),
            "{prompt:?} splits mid-paragraph: {opening:?}"
        );
    }
}

#[test]
fn the_handoff_paragraph_closes_every_demo_reply() {
    // `/login` → `/model` 的交接是最后说的东西，所以回合定案后屏幕上留着
    // 的就是它（`/copy` 复制的也是它）。它是每条回复共用的同一句原话——
    // 正因如此，`scripts/smoke.sh` 不管选中哪条 prompt，都能凭 "Two
    // commands away" 判定回合结束。
    assert!(HANDOFF.contains("/login") && HANDOFF.contains("/model"));
    // ……而且要把 `/login` 接通模型的三条路都点到：只提 key 的演示，会让
    // 本地服务器缺席于新用户拿到的第一个指引。
    for way in ["subscription", "API key", "local model"] {
        assert!(
            HANDOFF.contains(way),
            "the hand-off omits {way:?}: {HANDOFF}"
        );
    }
    for prompt in EVERY_REPLY {
        let reply = dummy_response(prompt);
        assert!(
            reply.ends_with(HANDOFF),
            "the reply for {prompt:?} doesn't close on the hand-off: {reply}"
        );
    }
    // 表格演示也是回复，同样可能落在第一轮。
    assert!(dummy_response("show me a table").ends_with(HANDOFF));
}

#[test]
fn tokens_concatenate_back_to_the_original_text() {
    // 压力分块器跟 `chunks` 一样忠实：不管边界落在哪，碎片拼回去逐字节
    // 等于输入。
    let text = "The **quick** brown\n\n```py\nfox = 1\n```\n| a | b |\n";
    assert_eq!(tokens(text).concat(), text);
    assert!(tokens("").is_empty());
    assert_eq!(tokens("x").concat(), "x");
}

#[test]
fn tokens_are_sub_word_pieces_never_longer_than_a_token() {
    // 慢模型推的是 *token* 而不是词：一次几个字符，切法不顾词或行的边界。
    // 每片最多 `TOKEN_MAX_CHARS` 长，长词因此会跨片断开——`chunks`（整词）
    // 永远切不出这种形状。
    let text = "supercalifragilisticexpialidocious is one word and this is more prose";
    let pieces = tokens(text);
    assert!(
        pieces.iter().all(|p| p.chars().count() <= TOKEN_MAX_CHARS),
        "a piece longer than a token: {pieces:?}"
    );
    assert!(
        pieces.len() > chunks(text).len(),
        "tokens are finer than words: {} pieces vs {} words",
        pieces.len(),
        chunks(text).len()
    );
}

#[test]
fn tokens_split_markdown_markers_and_line_breaks_apart() {
    // 压力的来源：边界落在渲染器依赖的标记**内部**——一段强调被切成 `*`
    // 加 `*bo`，围栏开头被切成 `` ` `` 加 ``` `` ```，段落空行跟下一行头
    // 几个字符挤在同一片——这正是真分词器碎片的形状，整词切法永远切不出
    // 来。
    let text = "aa**bold** text\n\n```rust\nlet x = 1;\n```\n";
    let pieces = tokens(text);
    let split_emphasis = pieces
        .windows(2)
        .any(|pair| pair[0].ends_with('*') && pair[1].starts_with('*'));
    let split_fence = pieces
        .windows(2)
        .any(|pair| pair[0].ends_with('`') && pair[1].starts_with('`'));
    let newline_mid_piece = pieces
        .iter()
        .any(|p| p.contains('\n') && !p.ends_with('\n'));
    assert!(
        split_emphasis,
        "no piece boundary inside a `**` run: {pieces:?}"
    );
    assert!(
        split_fence,
        "no piece boundary inside a ``` run: {pieces:?}"
    );
    assert!(
        newline_mid_piece,
        "no piece carries a newline followed by more text: {pieces:?}"
    );
    // ……而且碎片绝不把一个字符劈成两半。
    for piece in &pieces {
        assert!(!piece.is_empty(), "an empty piece streams nothing");
    }
    assert_eq!(tokens("🎮世界e\u{301}").concat(), "🎮世界e\u{301}");
}

#[test]
fn tokens_are_deterministic() {
    // 冒烟套件按碎片数给回合计时，所以切法每次运行都必须一样。
    let text = "some text to split the same way twice";
    assert_eq!(tokens(text), tokens(text));
}
