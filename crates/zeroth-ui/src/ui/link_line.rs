//! A **lone** URL line as a one-row link — `✦ github.com/yxxbc/zeroth` — the
//! brand mark, the host, and the path dim, every cell clickable through the
//! same OSC 8 carrier the rest of the conversation uses (`docs/ui/links.md`).
//!
//! This replaced the fetched preview card: a card meant one HTTP request per
//! lone link, on content the model wrote, with a cover download behind it
//! (`docs/ui/rich-links.md` *The ask*, and the privacy review in
//! `docs/research/harness-network-security.md`). The row needs no network at
//! all — the host already says where the link goes, and the terminal owns the
//! click — so a link in a reply costs exactly what the text costs.
//!
//! Pure: a URL in, rows out, with the wrap and the link dress from the modules
//! that already own them.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use zeroth_state::brand::Brand;
use zeroth_text::links;

use super::theme::*;
use super::wrap::cols;

/// The rows a lone URL becomes. `None` when `text` is not a whole URL — the
/// caller then keeps its own rendering.
///
/// The row is `{mark} {host}{path}`: the site alone when the path is empty or
/// just `/`, else the path dim after it — never the scheme, which no reader
/// needs twice. The host (and anything after it) is cut with a trailing `…`
/// at the row's width.
#[must_use]
pub fn link_line_lines(text: &str, width: u16) -> Option<Vec<Line<'static>>> {
    let url = text.trim();
    if !links::is_whole_url(url) {
        return None;
    }
    let host = zeroth_web::web::host_of(url)?;
    let brand = Brand::of_host(&host).unwrap_or(Brand::Docs);
    let mark = link_mark(url, brand);
    // Everything after the authority, verbatim: the path, query and fragment
    // as the URL spelled them.
    let rest = url
        .split_once("://")
        .map(|(_, tail)| tail)
        .unwrap_or_default();
    let after_authority = rest
        .find(['/', '?', '#'])
        .map(|at| &rest[at..])
        .unwrap_or_default();
    let path = if after_authority == "/" {
        ""
    } else {
        after_authority
    };
    // Two spaces of indent are the conversation's bullet column; the mark and
    // its gap follow, and the rest is the address.
    let prefix_cols = cols(LINK_LINE_INDENT) + BRAND_MARK_COLS;
    let room = usize::from(width).saturating_sub(prefix_cols).max(1);
    let host_cols = cols(&host);
    let path_room = room.saturating_sub(host_cols);
    let (host, path) = if host_cols > room {
        (fit(&host, room), String::new())
    } else if path.is_empty() || path_room == 0 {
        (host, String::new())
    } else {
        (host, fit(path, path_room))
    };
    let link_style = Style::new()
        .fg(link_url_color())
        .add_modifier(Modifier::UNDERLINED);
    Some(vec![Line::from(vec![
        Span::styled(
            format!("{LINK_LINE_INDENT}{mark} "),
            Style::new().fg(brand_color(brand.tone())),
        ),
        Span::styled(host, links::linked(link_style, url)),
        Span::styled(path, links::linked(link_style, url)),
    ])])
}

/// The row's mark: a GitHub **pull request** or **issue** link wears the
/// branch or issue glyph (the two are one `⎇` otherwise, so the reader cannot
/// tell a PR from an issue from a repository), every other host its brand
/// glyph (`docs/brand-icons.md`). Pure: the URL's own path says which.
fn link_mark(url: &str, brand: Brand) -> &'static str {
    if brand == Brand::GitHub {
        let rest = url
            .split_once("://")
            .map(|(_, tail)| tail)
            .unwrap_or_default();
        let path = rest.find('/').map(|at| &rest[at..]).unwrap_or_default();
        let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        return match segments.as_slice() {
            // github.com/{owner}/{repo}/pull/{n} — a pull request.
            [_, _, "pull", ..] | [_, _, "pulls", ..] => GITHUB_PULL_MARK,
            // github.com/{owner}/{repo}/issues/{n} — an issue.
            [_, _, "issues", ..] => GITHUB_ISSUE_MARK,
            _ => brand.glyph(),
        };
    }
    brand.glyph()
}

/// A **lone file path** line as a one-row link — `▸ src/main.rs` — the file's
/// devicon (or its ASCII stand-in) then the path, every cell clickable through
/// the same `file://` carrier the tool header uses (`docs/ui/links.md` *File
/// paths*). `None` when `text` is not a whole path, or the policy cannot place
/// it (a relative path with no cwd), so the caller keeps its own rendering.
///
/// The shown path is `PathDisplay::display`'s short form — relative under the
/// cwd, `~`-relative under home, absolute elsewhere; the target is the file's
/// absolute `file://` URI whatever short form is painted.
#[must_use]
pub fn file_link_line_lines(
    text: &str,
    width: u16,
    paths: &zeroth_model::tools::PathDisplay,
) -> Option<Vec<Line<'static>>> {
    let path = text.trim();
    if path.is_empty() || path.contains(char::is_whitespace) {
        return None;
    }
    let target = paths.file_url(links::strip_line_suffix(path))?;
    let shown = paths.display(path);
    let mark = zeroth_text::fileicon::glyph(&shown);
    let prefix_cols = cols(LINK_LINE_INDENT) + BRAND_MARK_COLS;
    let room = usize::from(width).saturating_sub(prefix_cols).max(1);
    let shown = fit(&shown, room);
    let link_style = Style::new()
        .fg(link_url_color())
        .add_modifier(Modifier::UNDERLINED);
    Some(vec![Line::from(vec![
        Span::styled(
            format!("{LINK_LINE_INDENT}{} ", mark.char()),
            Style::new().fg(link_url_color()),
        ),
        Span::styled(shown, links::linked(link_style, &target)),
    ])])
}

/// `text` cut to `room` display columns, an `…` marking the cut — wide glyphs
/// are kept whole, and the marker takes the room it needs, so the result never
/// outgrows the caller's budget.
fn fit(text: &str, room: usize) -> String {
    if cols(text) <= room {
        return text.to_string();
    }
    let room = room.saturating_sub(1).max(1);
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let width = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + width > room {
            break;
        }
        used += width;
        out.push(ch);
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroth_text::links::style_link;

    #[test]
    fn the_link_rows_never_carry_an_image_placement() {
        // The full-screen conversation scrolls and repaints, and a terminal
        // image placed in it is the reported ghost (`docs/ui/full-screen.md`) —
        // and kitty keeps such pixels above the text, so it smears where a
        // block-art terminal does not. These rows are the one mark that lands
        // in that frame: their only carrier is the OSC 8 link, never an image
        // carrier, so no terminal can place a picture from them.
        let paths = zeroth_model::tools::PathDisplay::new("/repo", None);
        let urls = [
            "https://github.com/yxxbc/zeroth",
            "https://github.com/yxxbc/zeroth/pull/1",
        ];
        for url in urls {
            for line in link_line_lines(url, 80).expect("a link row") {
                for span in &line.spans {
                    let carrier = span
                        .style
                        .underline_color
                        .unwrap_or(ratatui::style::Color::Reset);
                    assert!(
                        zeroth_media::images::carrier_parts(carrier).is_none(),
                        "{url}: a link row stamped an image placement"
                    );
                }
            }
        }
        for line in file_link_line_lines("/repo/src/main.rs", 80, &paths).expect("a file row") {
            for span in &line.spans {
                let carrier = span
                    .style
                    .underline_color
                    .unwrap_or(ratatui::style::Color::Reset);
                assert!(
                    zeroth_media::images::carrier_parts(carrier).is_none(),
                    "a file row stamped an image placement"
                );
            }
        }
    }

    #[test]
    fn a_lone_url_becomes_a_marked_one_row_link() {
        let rows = link_line_lines("https://github.com/yxxbc/zeroth", 80).expect("a link row");
        assert_eq!(rows.len(), 1, "one row, never a card");
        let text: String = rows[0]
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(text, "  ⎇ github.com/yxxbc/zeroth");
        assert_eq!(
            style_link(&rows[0].spans[1].style).as_deref(),
            Some("https://github.com/yxxbc/zeroth")
        );
        assert_eq!(
            style_link(&rows[0].spans[2].style).as_deref(),
            Some("https://github.com/yxxbc/zeroth")
        );
    }

    #[test]
    fn a_bare_host_link_spends_no_trailing_slash() {
        let rows = link_line_lines("https://example.com/", 80).expect("a link row");
        let text: String = rows[0]
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(text, "  ↗ example.com");
    }

    #[test]
    fn the_row_never_overflows_its_width() {
        for width in [12u16, 20, 40] {
            let rows = link_line_lines(
                "https://example.com/a/very/long/path/that/keeps/going?q=1",
                width,
            )
            .expect("a link row");
            let text: String = rows[0]
                .spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect();
            assert!(cols(&text) <= usize::from(width), "{width}: {text:?}");
        }
    }

    #[test]
    fn prose_and_inline_urls_keep_their_own_rendering() {
        for text in [
            "see https://example.com/a",
            "just words",
            "file:///etc/passwd",
            "```https://x.test```",
        ] {
            assert!(link_line_lines(text, 80).is_none(), "{text:?}");
        }
    }

    #[test]
    fn a_lone_file_path_becomes_a_devicon_row() {
        let paths = zeroth_model::tools::PathDisplay::new("/repo", None);
        let rows = file_link_line_lines("/repo/src/main.rs", 80, &paths).expect("a file row");
        assert_eq!(rows.len(), 1);
        let text: String = rows[0]
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert!(text.contains("src/main.rs"), "{text:?}");
        assert!(
            !text.contains("/repo/"),
            "the shown path is the short form: {text:?}"
        );
        assert_eq!(
            style_link(&rows[0].spans[1].style).as_deref(),
            Some("file:///repo/src/main.rs")
        );
    }

    #[test]
    fn a_tilde_path_shows_tilde_relative_and_links_absolute() {
        let paths = zeroth_model::tools::PathDisplay::new(
            "/home/u/proj",
            Some(std::path::PathBuf::from("/home/u")),
        );
        let rows = file_link_line_lines("/home/u/notes.txt", 80, &paths).expect("a file row");
        let text: String = rows[0]
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert!(text.contains("~/notes.txt"), "{text:?}");
        assert_eq!(
            style_link(&rows[0].spans[1].style).as_deref(),
            Some("file:///home/u/notes.txt")
        );
    }

    #[test]
    fn a_github_pull_and_issue_wear_their_own_marks() {
        let text = |url: &str| -> String {
            let rows = link_line_lines(url, 80).expect("a link row");
            rows[0]
                .spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        };
        let pr = text("https://github.com/yxxbc/zeroth/pull/42");
        assert!(pr.contains(GITHUB_PULL_MARK), "{pr:?}");
        let issue = text("https://github.com/yxxbc/zeroth/issues/7");
        assert!(issue.contains(GITHUB_ISSUE_MARK), "{issue:?}");
        let repo = text("https://github.com/yxxbc/zeroth");
        assert!(
            !repo.contains(GITHUB_PULL_MARK) && !repo.contains(GITHUB_ISSUE_MARK),
            "a plain repo link keeps the brand mark: {repo:?}"
        );
    }

    #[test]
    fn a_relative_path_with_no_cwd_is_not_a_file_row() {
        let rows = file_link_line_lines(
            "src/main.rs",
            80,
            &zeroth_model::tools::PathDisplay::VERBATIM,
        );
        assert!(rows.is_none());
    }
}
