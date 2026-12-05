//! Unicode box-drawing renderer for `mermaid` fenced code blocks.

use std::collections::{HashMap, HashSet};

use ratatui::style::Style;
use ratatui::text::Span;

use super::theme::{border_color, inline_code_color};
use super::wrap::cols;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    TopDown,
    LeftRight,
}

struct Edge {
    from: String,
    to: String,
    label: Option<String>,
}

/// Render a `mermaid` code block into styled box-drawing rows when it parses as
/// a supported diagram (`flowchart` / `graph` or `sequenceDiagram`) and fits
/// within `width`. Returns `None` to fall back to ordinary code rendering.
pub(super) fn render_mermaid(
    lines: &[String],
    width: u16,
    base: Style,
) -> Option<Vec<Vec<Span<'static>>>> {
    let first = lines.iter().find(|l| !l.trim().is_empty())?.trim();
    if first.starts_with("sequenceDiagram") {
        return render_sequence(lines, width, base);
    }
    if first.starts_with("flowchart") || first.starts_with("graph") {
        let dir = if first.contains("LR") || first.contains("RL") {
            Direction::LeftRight
        } else {
            Direction::TopDown
        };
        return render_flowchart(lines, dir, width, base);
    }
    None
}

fn parse_node_token(raw: &str) -> (String, Option<String>) {
    let s = raw.trim();
    for (open, close) in [
        ("([", "])"),
        ("[[", "]]"),
        ("((", "))"),
        ("[", "]"),
        ("(", ")"),
        ("{", "}"),
    ] {
        if let Some(start) = s.find(open)
            && s.ends_with(close)
            && start + open.len() <= s.len() - close.len()
        {
            let id = s[..start].trim();
            let label = s[start + open.len()..s.len() - close.len()]
                .trim()
                .trim_matches('"');
            if !id.is_empty() && !label.is_empty() {
                return (id.to_string(), Some(label.to_string()));
            }
        }
    }
    (s.to_string(), None)
}

struct ParsedEdge {
    from_id: String,
    from_label: Option<String>,
    edge_label: Option<String>,
    to_id: String,
    to_label: Option<String>,
}

fn parse_edge_line(line: &str) -> Option<ParsedEdge> {
    // Handle `A -->|label| B` or `A -.->|label| B` or `A ==>|label| B` or `A --> B`
    for arrow in ["-->", "-.->", "==>", "---"] {
        if let Some(pos) = line.find(arrow) {
            let left = line[..pos].trim();
            let mut right = line[pos + arrow.len()..].trim();
            let mut edge_label = None;
            if let Some(rest) = right.strip_prefix('|')
                && let Some(end) = rest.find('|')
            {
                edge_label = Some(rest[..end].trim().to_string());
                right = rest[end + 1..].trim();
            }
            if !left.is_empty() && !right.is_empty() {
                let (from_id, from_label) = parse_node_token(left);
                let (to_id, to_label) = parse_node_token(right);
                return Some(ParsedEdge {
                    from_id,
                    from_label,
                    edge_label,
                    to_id,
                    to_label,
                });
            }
        }
    }
    None
}

fn box_lines(label: &str, border: Style, text_style: Style) -> Vec<Vec<Span<'static>>> {
    let inner_w = cols(label) + 2;
    let top = format!("┌{}┐", "─".repeat(inner_w));
    let mid_left = "│ ";
    let mid_right = " │";
    let bot = format!("└{}┘", "─".repeat(inner_w));
    vec![
        vec![Span::styled(top, border)],
        vec![
            Span::styled(mid_left.to_string(), border),
            Span::styled(label.to_string(), text_style),
            Span::styled(mid_right.to_string(), border),
        ],
        vec![Span::styled(bot, border)],
    ]
}

fn render_flowchart(
    lines: &[String],
    dir: Direction,
    width: u16,
    base: Style,
) -> Option<Vec<Vec<Span<'static>>>> {
    let mut labels: HashMap<String, String> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut edges: Vec<Edge> = Vec::new();

    let mut register = |id: String, label: Option<String>| {
        if !labels.contains_key(&id) {
            order.push(id.clone());
            labels.insert(id.clone(), label.unwrap_or_else(|| id.clone()));
        } else if let Some(l) = label {
            labels.insert(id, l);
        }
    };

    for raw in lines {
        let line = raw.trim();
        if line.is_empty()
            || line.starts_with("flowchart")
            || line.starts_with("graph")
            || line.starts_with("%%")
            || line.starts_with("subgraph")
            || line == "end"
            || line.starts_with("classDef")
            || line.starts_with("style ")
        {
            continue;
        }
        let line = line.trim_end_matches(';').trim();
        if let Some(parsed) = parse_edge_line(line) {
            register(parsed.from_id.clone(), parsed.from_label);
            register(parsed.to_id.clone(), parsed.to_label);
            edges.push(Edge {
                from: parsed.from_id,
                to: parsed.to_id,
                label: parsed.edge_label,
            });
        } else {
            let (id, label) = parse_node_token(line);
            if !id.is_empty() && !id.contains(' ') {
                register(id, label);
            }
        }
    }

    if order.is_empty() {
        return None;
    }

    let border = Style::new().fg(border_color());
    let node_style = base.fg(inline_code_color());
    let edge_style = base;

    // Render linear/branching chain cleanly depending on direction.
    if dir == Direction::LeftRight && edges.len() <= 5 && is_simple_chain(&order, &edges) {
        let total_w: usize = order.iter().map(|id| cols(&labels[id]) + 4).sum::<usize>()
            + edges
                .iter()
                .map(|e| e.label.as_deref().map_or(5, |l| cols(l) + 4))
                .sum::<usize>();
        if total_w <= usize::from(width) {
            return Some(render_lr_chain(
                &order, &labels, &edges, border, node_style, edge_style,
            ));
        }
    }

    // Top-down vertical layout (also used when LR is wider than terminal width).
    let mut out = Vec::new();
    let mut seen_edges: HashSet<usize> = HashSet::new();
    for (idx, id) in order.iter().enumerate() {
        let label = &labels[id];
        if cols(label) + 4 > usize::from(width) {
            return None;
        }
        out.extend(box_lines(label, border, node_style));
        let outgoing: Vec<(usize, &Edge)> = edges
            .iter()
            .enumerate()
            .filter(|(ei, e)| !seen_edges.contains(ei) && &e.from == id)
            .collect();
        let next_id = order.get(idx + 1);
        for (ei, edge) in outgoing {
            seen_edges.insert(ei);
            let center = (cols(label) + 4) / 2;
            let pad = " ".repeat(center);
            if next_id == Some(&edge.to) {
                if let Some(el) = &edge.label {
                    out.push(vec![
                        Span::styled(format!("{pad}│ "), border),
                        Span::styled(el.clone(), edge_style),
                    ]);
                } else {
                    out.push(vec![Span::styled(format!("{pad}│"), border)]);
                }
                out.push(vec![Span::styled(format!("{pad}▼"), border)]);
            } else {
                let target_label = &labels[&edge.to];
                let arrow = match &edge.label {
                    Some(el) => format!("{pad}└─ {el} ─▶ {target_label}"),
                    None => format!("{pad}└─▶ {target_label}"),
                };
                if cols(&arrow) > usize::from(width) {
                    return None;
                }
                out.push(vec![Span::styled(arrow, edge_style)]);
            }
        }
    }
    Some(out)
}

fn is_simple_chain(order: &[String], edges: &[Edge]) -> bool {
    if order.len() != edges.len() + 1 {
        return false;
    }
    order
        .windows(2)
        .zip(edges.iter())
        .all(|(pair, edge)| pair[0] == edge.from && pair[1] == edge.to)
}

fn render_lr_chain(
    order: &[String],
    labels: &HashMap<String, String>,
    edges: &[Edge],
    border: Style,
    node_style: Style,
    edge_style: Style,
) -> Vec<Vec<Span<'static>>> {
    let mut row_top: Vec<Span<'static>> = Vec::new();
    let mut row_mid: Vec<Span<'static>> = Vec::new();
    let mut row_bot: Vec<Span<'static>> = Vec::new();
    for (idx, id) in order.iter().enumerate() {
        let label = &labels[id];
        let inner_w = cols(label) + 2;
        row_top.push(Span::styled(format!("┌{}┐", "─".repeat(inner_w)), border));
        row_mid.push(Span::styled("│ ".to_string(), border));
        row_mid.push(Span::styled(label.clone(), node_style));
        row_mid.push(Span::styled(" │".to_string(), border));
        row_bot.push(Span::styled(format!("└{}┘", "─".repeat(inner_w)), border));
        if let Some(edge) = edges.get(idx) {
            match &edge.label {
                Some(el) => {
                    let gap = " ".repeat(cols(el) + 4);
                    row_top.push(Span::raw(gap.clone()));
                    row_mid.push(Span::styled(format!("─{el}─▶"), edge_style));
                    row_bot.push(Span::raw(gap));
                }
                None => {
                    row_top.push(Span::raw("     "));
                    row_mid.push(Span::styled(" ──▶ ", border));
                    row_bot.push(Span::raw("     "));
                }
            }
        }
    }
    vec![row_top, row_mid, row_bot]
}

fn render_sequence(lines: &[String], width: u16, base: Style) -> Option<Vec<Vec<Span<'static>>>> {
    let mut participants: Vec<String> = Vec::new();
    let mut messages: Vec<(String, String, String)> = Vec::new();
    for raw in lines {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("sequenceDiagram") || line.starts_with("%%") {
            continue;
        }
        if let Some(rest) = line.strip_prefix("participant ") {
            let name = rest.split(" as ").next().unwrap_or(rest).trim().to_string();
            if !name.is_empty() && !participants.contains(&name) {
                participants.push(name);
            }
            continue;
        }
        for arrow in ["-->>", "->>", "-->", "->"] {
            if let Some(pos) = line.find(arrow) {
                let from = line[..pos].trim().to_string();
                let rest = line[pos + arrow.len()..].trim();
                let (to, msg) = rest.split_once(':').unwrap_or((rest, ""));
                let to = to.trim().to_string();
                if !from.is_empty() && !to.is_empty() {
                    if !participants.contains(&from) {
                        participants.push(from.clone());
                    }
                    if !participants.contains(&to) {
                        participants.push(to.clone());
                    }
                    messages.push((from, to, msg.trim().to_string()));
                }
                break;
            }
        }
    }
    if participants.is_empty() || messages.is_empty() {
        return None;
    }
    let border = Style::new().fg(border_color());
    let node_style = base.fg(inline_code_color());
    let mut out = Vec::new();
    let header = participants
        .iter()
        .map(|p| format!("[{p}]"))
        .collect::<Vec<_>>()
        .join("   ");
    if cols(&header) > usize::from(width) {
        return None;
    }
    out.push(vec![Span::styled(header, node_style)]);
    for (from, to, msg) in messages {
        let row = if msg.is_empty() {
            format!("  {from} ──▶ {to}")
        } else {
            format!("  {from} ──▶ {to}: {msg}")
        };
        if cols(&row) > usize::from(width) {
            return None;
        }
        out.push(vec![Span::styled(row, border)]);
    }
    Some(out)
}
