//! Link marking for inline spans (`docs/ui/links.md`): bare URLs and markdown
//! links keep their whole target through wrapping, so each fragment of a
//! hard-broken URL still opens the complete address.

use super::*;
use crate::ui::inline::{inline_spans, inline_spans_with_paths, wrap_inline};
use crate::ui::theme::link_url_color;
use zeroth_text::links::style_link;
use zeroth_text::markdown::parse_inline;

/// The `(text, target)` pairs among spans that carry a link.
fn links_of(segments: &[(String, Style)]) -> Vec<(String, String)> {
    segments
        .iter()
        .filter_map(|(text, style)| style_link(style).map(|url| (text.clone(), url.to_string())))
        .collect()
}

/// Parse `source` and lay its inline spans out with the default style.
fn rendered(source: &str) -> Vec<(String, Style)> {
    inline_spans(&parse_inline(source), Style::default())
}

/// The visible text a span list produces.
fn flat_text(segments: &[(String, Style)]) -> String {
    segments.iter().map(|(text, _)| text.as_str()).collect()
}

/// The style on the span whose text is exactly `needle`.
fn style_of(segments: &[(String, Style)], needle: &str) -> Style {
    segments
        .iter()
        .find(|(text, _)| text == needle)
        .map(|(_, style)| *style)
        .unwrap_or_else(|| panic!("no span reads {needle:?}: {segments:?}"))
}

fn has_link(links: &[(String, String)], text: &str, target: &str) -> bool {
    links
        .iter()
        .any(|(shown, url)| shown == text && url == target)
}

#[test]
fn a_bare_url_is_marked_with_its_full_target() {
    let url = "https://github.com/devuser";
    let segments = rendered(&format!("the credit lives at {url}. That is"));
    assert_eq!(
        links_of(&segments),
        vec![(url.to_string(), url.to_string())],
        "only the URL text carries the link: {segments:?}"
    );

    // A URL wears the link dress; the prose around it does not, and the
    // visible characters stay exactly as before.
    let dress = style_of(&segments, url);
    assert_eq!(dress.fg, Some(link_url_color()));
    assert!(dress.add_modifier.contains(Modifier::UNDERLINED));
    assert_eq!(
        flat_text(&segments),
        format!("the credit lives at {url}. That is")
    );
}

#[test]
fn a_markdown_link_marks_its_text_and_shown_url() {
    let target = "https://x.com/d";
    let segments = rendered("see [docs](https://x.com/d) ok");
    let links = links_of(&segments);
    assert!(
        has_link(&links, "docs", target),
        "link text clickable: {links:?}"
    );
    assert!(
        has_link(&links, target, target),
        "shown URL clickable: {links:?}"
    );

    // On screen it still reads `docs (url)`.
    assert_eq!(flat_text(&segments), "see docs (https://x.com/d) ok");
    // The surrounding parens are prose; only the URL inside links.
    for (text, style) in &segments {
        if text == " (" || text == ")" {
            assert_eq!(style_link(style), None, "paren is no link: {text:?}");
        }
    }
}

#[test]
fn nested_emphasis_inside_a_link_text_keeps_the_target() {
    let segments = rendered("[**bold** docs](https://x.com/n)");
    let bold = style_of(&segments, "bold");
    assert!(bold.add_modifier.contains(Modifier::BOLD), "bold survives");
    assert_eq!(
        style_link(&bold).as_deref(),
        Some("https://x.com/n"),
        "nested text keeps the target"
    );
}

#[test]
fn code_spans_link_urls_without_changing_their_text_or_style() {
    let base = Style::new().add_modifier(Modifier::BOLD);
    let code =
        "curl  \"https://one.example.test/?token=0123456789abcdef\" https://two.example.test/path";
    let segments = inline_spans(&parse_inline(&format!("`{code}`")), base);
    let expected: Vec<(String, String)> = [
        "https://one.example.test/?token=0123456789abcdef",
        "https://two.example.test/path",
    ]
    .into_iter()
    .map(|url| (url.to_string(), url.to_string()))
    .collect();
    assert_eq!(
        links_of(&segments),
        expected,
        "code URLs still need explicit targets: {segments:?}"
    );
    assert_eq!(flat_text(&segments), code, "code text is untouched");
    for (text, mut style) in segments {
        style.underline_color = None; // the carrier is invisible; drop it
        assert_eq!(
            style,
            base.fg(crate::ui::theme::inline_code_color()),
            "code keeps its dress, URL or not: {text:?}"
        );
    }
}

#[test]
fn an_inline_code_url_preserves_its_literal_trailing_punctuation() {
    let suffixes = ["!", "?", ".", ",", ";", ":", "'", ")", "]", "}"];
    for suffix in suffixes {
        let url = format!("https://example.test/?token=abc{suffix}");
        let segments = inline_spans(&parse_inline(&format!("`{url}`")), Style::default());
        assert_eq!(
            links_of(&segments),
            vec![(url.clone(), url)],
            "code keeps its {suffix:?} inside the URL"
        );
    }
    let prose = rendered("see https://example.test/?token=abc!");
    assert_eq!(
        links_of(&prose),
        vec![(
            "https://example.test/?token=abc".into(),
            "https://example.test/?token=abc".into()
        )],
        "prose still trims the punctuation"
    );
}

#[test]
fn a_bare_url_inside_emphasis_is_still_marked() {
    let segments = rendered("**see https://x.com/e now**");
    let links = links_of(&segments);
    let url = "https://x.com/e";
    assert_eq!(
        links,
        vec![(url.to_string(), url.to_string())],
        "autolinking walks into emphasis: {segments:?}"
    );
}

#[test]
fn wrap_keeps_the_target_on_every_fragment_of_a_hard_broken_url() {
    // The reported bug: a URL wider than the row hard-breaks, and the
    // terminal's own per-row detection then opened only the first fragment.
    // Every fragment must carry the FULL target.
    let url = "https://github.com/devuser";
    let segments = rendered("created by devuser at https://github.com/devuser today");
    let rows = wrap_inline(&segments, 12); // far narrower than the URL
    let fragments: Vec<(String, String)> = rows
        .iter()
        .flatten()
        .filter_map(|span| {
            let target = style_link(&span.style)?;
            Some((span.content.to_string(), target.to_string()))
        })
        .collect();

    assert!(
        fragments.len() >= 2,
        "the URL does split at width 12: {rows:?}"
    );
    for (piece, target) in &fragments {
        assert_eq!(target, url, "fragment {piece:?} opens the whole URL");
    }
    let rejoined: String = fragments.iter().map(|(piece, _)| piece.as_str()).collect();
    assert_eq!(rejoined, url, "the pieces spell exactly the URL");
}

#[test]
fn a_markdown_targets_decoration_parens_stay_prose() {
    // Reported in `docs/ui/links.md` *The decoration parens*: the ` (` and `)`
    // around a shown target picked up the link's colour and underline, so the
    // eye read them as part of the link while a click — carried only by the
    // marked run — opened the URL without them. They are decoration, not link
    // text: prose dress and no carrier.
    let base = Style::new().fg(crate::ui::theme::ai_color());
    let segments = inline_spans(&parse_inline("see [docs](https://x.com/d) ok"), base);
    assert_eq!(
        flat_text(&segments),
        "see docs (https://x.com/d) ok",
        "text unchanged"
    );
    for (text, style) in &segments {
        if text.contains(['(', ')']) {
            assert_eq!(*style, base, "paren keeps prose dress: {text:?}");
            assert_eq!(style_link(style), None, "paren carries no target: {text:?}");
        }
    }

    // The URL between the parens still carries both dress and target.
    let url_style = style_of(&segments, "https://x.com/d");
    assert_eq!(url_style.fg, Some(link_url_color()));
    assert!(url_style.add_modifier.contains(Modifier::UNDERLINED));
    assert_eq!(style_link(&url_style).as_deref(), Some("https://x.com/d"));

    // Wrapping must not smuggle the dress back in: rows re-coalesce spans per
    // style, so a paren that kept the link colour would return underlined.
    for width in [5, 12, 80] {
        for span in wrap_inline(&segments, width).iter().flatten() {
            if span.content.contains(['(', ')']) {
                assert_eq!(span.style, base, "wrapped at {width}: {span:?}");
                assert_eq!(style_link(&span.style), None, "wrapped at {width}");
            }
        }
    }
}

#[test]
fn literal_url_marking_handles_every_style_boundary_and_multiple_urls() {
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let italic = Style::new().add_modifier(Modifier::ITALIC);
    let text =
        "λ ['https://one.example.test/a_(b)!','https://two.example.test/日本?q=one&two=2?'] end";
    let urls = [
        "https://one.example.test/a_(b)!",
        "https://two.example.test/日本?q=one&two=2?",
    ];
    // Split at both ends, at the scheme/body boundary and inside each target;
    // empty highlighter spans must never invent a link.
    let boundaries = (0..=text.len()).filter(|&at| text.is_char_boundary(at));
    for split in boundaries {
        let pieces = vec![
            (text[..split].to_string(), bold),
            (String::new(), italic),
            (text[split..].to_string(), italic),
        ];
        let marked = crate::ui::inline::linkify_code_segments(pieces);
        assert_eq!(
            marked
                .iter()
                .map(|(text, _)| text.as_str())
                .collect::<String>(),
            text,
            "bytes survive at {split}"
        );
        let links = links_of(&marked);
        assert!(
            links
                .iter()
                .all(|(shown, url)| !shown.is_empty() && urls.contains(&url.as_str())),
            "only real URLs link at {split}: {links:?}"
        );
        for url in urls {
            let joined: String = links
                .iter()
                .filter(|(_, target)| target == url)
                .map(|(shown, _)| shown.as_str())
                .collect();
            assert_eq!(joined, url, "full target survives at {split}");
        }
    }
}

#[test]
fn literal_url_marking_leaves_non_url_segments_unchanged() {
    let segments = vec![
        ("let x = ".into(), Style::new().add_modifier(Modifier::BOLD)),
        ("42;  // plain code".into(), Style::default()),
        (String::new(), Style::default()),
    ];
    assert_eq!(
        crate::ui::inline::linkify_code_segments(segments.clone()),
        segments
    );
}

#[test]
fn literal_url_marking_crosses_syntax_styles_and_preserves_unicode_and_spacing() {
    const TARGET: &str = "https://example.test/日本?q=one&two=2";
    let first = Style::new().add_modifier(Modifier::BOLD);
    let second = Style::new().add_modifier(Modifier::ITALIC);
    let segments = vec![
        ("λ  \"htt".to_string(), first),
        ("ps://example.test/日本?q=one".to_string(), second),
        ("&two=2\"  end".to_string(), first),
    ];
    let actual = crate::ui::inline::linkify_code_segments(segments.clone());
    let links = links_of(&actual);
    assert_eq!(
        links
            .iter()
            .map(|(shown, _)| shown.as_str())
            .collect::<String>(),
        TARGET,
        "the URL crosses the style boundary whole"
    );
    assert!(
        links.iter().all(|(_, target)| target == TARGET),
        "{links:?}"
    );

    // Every non-URL character keeps its original style; only the invisible
    // underline carrier differs.
    fn glyphs(segments: Vec<(String, Style)>) -> Vec<(char, Style)> {
        segments
            .into_iter()
            .flat_map(|(text, mut style)| {
                style.underline_color = None;
                text.chars().map(|c| (c, style)).collect::<Vec<_>>()
            })
            .collect()
    }
    assert_eq!(glyphs(actual), glyphs(segments));
}

#[test]
fn a_prose_path_carries_its_file_target_only_with_a_policy() {
    // docs/ui/rich-links.md: detection is lexical; the caller's PathDisplay
    // turns the slice into an absolute file URI. No policy means no change.
    let nodes = parse_inline("edited src/app.rs:12, see it");
    let plain = inline_spans(&nodes, Style::default());
    assert!(
        links_of(&plain).is_empty(),
        "no policy, no path links: {}",
        flat_text(&plain)
    );

    let paths = zeroth_model::tools::PathDisplay::new("/repo", None);
    let marked = inline_spans_with_paths(&nodes, Style::default(), Some(&paths));
    assert_eq!(
        links_of(&marked),
        vec![(
            "src/app.rs".to_string(),
            "file:///repo/src/app.rs".to_string()
        )]
    );
    assert_eq!(
        flat_text(&marked),
        "edited src/app.rs:12, see it",
        "visible text never changes"
    );
}

#[test]
fn a_markdown_link_to_a_local_path_resolves_against_the_policy() {
    let nodes =
        parse_inline("[app](src/app.rs:12) and [home](~/notes.txt) and [web](https://x.test)");
    let paths = zeroth_model::tools::PathDisplay::new("/repo", Some("/Users/alice".into()));
    let links = links_of(&inline_spans_with_paths(
        &nodes,
        Style::default(),
        Some(&paths),
    ));
    let cases = [
        ("app", "file:///repo/src/app.rs", "relative link"),
        ("home", "file:///Users/alice/notes.txt", "tilde link"),
        ("web", "https://x.test", "http URL"),
    ];
    for (text, target, what) in cases {
        assert!(
            has_link(&links, text, target),
            "{what} resolves as expected: {links:?}"
        );
    }
}

#[test]
fn a_style_change_inside_a_cjk_word_wraps_without_splitting_a_character() {
    // 报告：折行时 panic，`end byte index 137 is not a char boundary`，
    // 断在 '“' 里。词里样式一变切成两个片段，`split_atoms` 的游标却从原子
    // 起点起算，片段末端被整体挪前，切片端点掉进多字节字符。
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let segments = vec![
        ("a".to_string(), Style::default()),
        ("果“好”".to_string(), bold),
    ];
    for width in [1, 4, 80] {
        let rows = wrap_inline(&segments, width);
        let text: String = rows
            .iter()
            .flatten()
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(text, "a果“好”", "宽 {width} 时字符不被切开");
    }
}

#[test]
fn styled_wrapping_never_panics_on_any_character_boundary() {
    // 上面的回归只钉了一个具体字符串。这条是**属性**：任意样式切分、任意
    // 文本（多字节、标点、宽字形）、任意宽度都不能 panic，拼回来还必须与
    // 原文逐字相同——切片端点落在多字节字符中间就是 panic 的来源。
    let styles = [
        Style::default(),
        Style::new().add_modifier(Modifier::BOLD),
        Style::new().fg(ratatui::style::Color::Red),
    ];
    let texts = [
        "a果“好”",
        "如果第 1 点里还看到「两段折成一行」或者某段仍摊开着",
        "引号“和”之间，逗号、句号。",
        "한국어 텍스트입니다",
        "日本語のテキストです。",
        "emoji 👨‍👩‍👧‍👦 与 é",
    ];
    for text in texts {
        for split in 0..text.chars().count() {
            let at = text
                .char_indices()
                .nth(split)
                .map_or(text.len(), |(idx, _)| idx);
            for (lhs, rhs) in [(at, &text[at..]), (0, text)].iter().map(|(a, b)| (*a, *b)) {
                let segments = vec![
                    (text[..lhs].to_string(), styles[0]),
                    (rhs.to_string(), styles[1]),
                ];
                for width in [1u16, 2, 3, 5, 8, 13, 21, 40] {
                    let rows = wrap_inline(&segments, width);
                    let joined: String = rows
                        .iter()
                        .flatten()
                        .map(|span| span.content.as_ref())
                        .collect::<String>()
                        .chars()
                        .filter(|c| !c.is_whitespace())
                        .collect();
                    let expected: String = text.chars().filter(|c| !c.is_whitespace()).collect();
                    assert_eq!(joined, expected, "width {width} changed: {text:?}");
                }
            }
        }
    }
}
