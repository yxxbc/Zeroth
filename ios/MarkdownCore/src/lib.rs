//! 输出供 iOS 原生视图消费的 Markdown 文档树。
mod live_chat;

use linkify::{LinkFinder, LinkKind};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag};
use serde::Serialize;

#[derive(Default, Serialize)]
struct Node {
    kind: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    number: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    align: Vec<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    children: Vec<Node>,
}

impl Node {
    fn new(kind: &'static str) -> Self {
        Self {
            kind,
            ..Self::default()
        }
    }

    fn text(kind: &'static str, text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::new(kind)
        }
    }
}

#[uniffi::export]
pub fn parse_markdown(source: String) -> String {
    let options = Options::ENABLE_GFM
        | Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_MATH;
    let mut stack = vec![Node::new("document")];
    let mut links = LinkFinder::new();
    links.url_must_have_scheme(false);
    let mut opaque = 0;
    for event in Parser::new_ext(&source, options) {
        match event {
            Event::Start(tag) => {
                let node = from_tag(tag);
                if matches!(
                    node.kind,
                    "code" | "mermaid" | "link" | "image" | "htmlBlock"
                ) {
                    opaque += 1;
                }
                stack.push(node);
            }
            Event::End(_) => {
                if let Some(node) = stack.pop() {
                    if matches!(
                        node.kind,
                        "code" | "mermaid" | "link" | "image" | "htmlBlock"
                    ) {
                        opaque -= 1;
                    }
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(node);
                    }
                }
            }
            inline => {
                if let Some(parent) = stack.last_mut() {
                    append_inline(
                        &mut parent.children,
                        inline,
                        (opaque == 0).then_some(&links),
                    );
                }
            }
        }
    }
    stack
        .pop()
        .and_then(|root| serde_json::to_string(&root.children).ok())
        .unwrap_or_else(|| "[]".to_owned())
}

fn from_tag(tag: Tag<'_>) -> Node {
    match tag {
        Tag::Paragraph => Node::new("paragraph"),
        Tag::Heading { level, .. } => Node {
            number: Some(level as u64),
            ..Node::new("heading")
        },
        Tag::BlockQuote(kind) => kind.map_or_else(
            || Node::new("quote"),
            |label| Node::text("quote", format!("{label:?}")),
        ),
        Tag::CodeBlock(kind) => {
            let language = match kind {
                CodeBlockKind::Fenced(info) => {
                    info.split_whitespace().next().unwrap_or("").to_owned()
                }
                CodeBlockKind::Indented => String::new(),
            };
            Node::text(
                if language == "mermaid" {
                    "mermaid"
                } else {
                    "code"
                },
                language,
            )
        }
        Tag::HtmlBlock => Node::new("htmlBlock"),
        Tag::List(number) => Node {
            number,
            ..Node::new("list")
        },
        Tag::Item => Node::new("item"),
        Tag::FootnoteDefinition(label) => Node::text("footnote", label.into_string()),
        Tag::Table(align) => Node {
            align: align
                .into_iter()
                .map(|value| match value {
                    Alignment::None | Alignment::Left => "left",
                    Alignment::Center => "center",
                    Alignment::Right => "right",
                })
                .collect(),
            ..Node::new("table")
        },
        Tag::TableHead => Node::new("tableHead"),
        Tag::TableRow => Node::new("tableRow"),
        Tag::TableCell => Node::new("tableCell"),
        Tag::Emphasis => Node::new("emphasis"),
        Tag::Strong => Node::new("strong"),
        Tag::Strikethrough => Node::new("strike"),
        Tag::Link { dest_url, .. } => Node::text("link", dest_url.into_string()),
        Tag::Image { dest_url, .. } => Node::text("image", dest_url.into_string()),
        _ => Node::new("group"),
    }
}

fn append_inline(nodes: &mut Vec<Node>, event: Event<'_>, links: Option<&LinkFinder>) {
    let node = match event {
        Event::Text(text) => {
            if let Some(finder) = links {
                let mut end = 0;
                for link in finder.links(&text) {
                    let value = link.as_str();
                    let dest = match link.kind() {
                        LinkKind::Url if value.starts_with("www.") => format!("https://{value}"),
                        LinkKind::Url
                            if value.starts_with("http://") || value.starts_with("https://") =>
                        {
                            value.to_owned()
                        }
                        LinkKind::Email => format!("mailto:{value}"),
                        _ => continue,
                    };
                    if end < link.start() {
                        nodes.push(Node::text("text", &text[end..link.start()]));
                    }
                    let mut node = Node::text("link", dest);
                    node.children.push(Node::text("text", value));
                    nodes.push(node);
                    end = link.end();
                }
                if end == text.len() {
                    return;
                }
                Node::text("text", &text[end..])
            } else {
                Node::text("text", text.into_string())
            }
        }
        Event::Code(text) => Node::text("inlineCode", text.into_string()),
        Event::InlineMath(text) => Node::text("inlineMath", text.into_string()),
        Event::DisplayMath(text) => Node::text("displayMath", text.into_string()),
        Event::Html(text) | Event::InlineHtml(text) => Node::text("html", text.into_string()),
        Event::FootnoteReference(text) => Node::text("footnoteRef", text.into_string()),
        Event::SoftBreak => Node::text("text", " "),
        Event::HardBreak => Node::text("text", "\n"),
        Event::Rule => Node::new("rule"),
        Event::TaskListMarker(checked) => Node {
            number: Some(u64::from(checked)),
            ..Node::new("task")
        },
        Event::Start(_) | Event::End(_) => return,
    };
    nodes.push(node);
}

uniffi::setup_scaffolding!();

#[cfg(test)]
mod tests {
    use super::parse_markdown;

    #[test]
    fn emits_rich_blocks_and_keeps_untrusted_html_literal() {
        let source = "# Heading\n\n| A | B |\n|:-|--:|\n| one | two |\n\n- [x] Done\n\n~~Strike~~ $x^2$ [^a]\n\n$$\ny = x\n$$\n\n[^a]: Footnote\n\n```mermaid\nflowchart LR\n A --> B\n```\n\n<div>Literal</div>\n\nhttps://example.com";
        let document = parse_markdown(source.to_owned());
        for kind in [
            "heading",
            "table",
            "task",
            "strike",
            "inlineMath",
            "displayMath",
            "footnoteRef",
            "footnote",
            "mermaid",
            "html",
            "link",
        ] {
            assert!(
                document.contains(&format!("\"kind\":\"{kind}\"")),
                "Missing {kind}: {document}"
            );
        }
        assert!(document.contains("Footnote"));
    }
}
