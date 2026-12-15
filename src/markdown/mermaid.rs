//! Native pure-Rust Mermaid diagram parser and `egui::Painter` renderer.

use std::collections::HashMap;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2,
};

use crate::themes::Theme;

#[derive(Clone)]
struct FlowNode {
    id: String,
    label: String,
    is_diamond: bool,
    layer: usize,
    row: usize,
}

#[derive(Clone)]
struct FlowEdge {
    from: String,
    to: String,
    label: Option<String>,
}

#[derive(Clone)]
struct SeqMsg {
    from: String,
    to: String,
    text: String,
    dashed: bool,
}

/// Render `mermaid` flowchart and sequence diagram blocks natively via `egui::Painter`.
pub fn render_mermaid_block(ui: &mut egui::Ui, src: &str, theme: Theme) {
    let trimmed = src.trim();
    let first = trimmed.lines().next().unwrap_or("").trim();

    if first.starts_with("flowchart") || first.starts_with("graph") {
        let top_down = first.contains("TD") || first.contains("TB");
        if let Some((nodes, edges)) = parse_mermaid_flowchart(trimmed) {
            paint_flowchart(ui, &nodes, &edges, top_down, theme);
            return;
        }
    } else if first.starts_with("sequenceDiagram")
        && let Some((participants, msgs)) = parse_mermaid_sequence(trimmed)
    {
        paint_sequence_diagram(ui, &participants, &msgs, theme);
        return;
    }

    egui::Frame::new()
        .fill(theme.surface)
        .stroke(Stroke::new(1.0, theme.border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.monospace(trimmed);
        });
}

fn diagram_frame(
    ui: &mut egui::Ui,
    size: Vec2,
    theme: Theme,
    draw_fn: impl FnOnce(&egui::Painter, Rect),
) {
    egui::Frame::new()
        .fill(theme.surface)
        .stroke(Stroke::new(1.0, theme.border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(4))
        .show(ui, |ui| {
            egui::ScrollArea::horizontal()
                .id_salt(ui.next_auto_id())
                .show(ui, |ui| {
                    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                    let painter = ui.painter_at(rect);
                    draw_fn(&painter, rect);
                });
        });
}

fn parse_node_token(tok: &str) -> (String, Option<(String, bool)>) {
    let tok = tok.trim();
    for (open, close, diamond) in [('[', ']', false), ('{', '}', true), ('(', ')', false)] {
        if let Some(op) = tok.find(open)
            && tok.ends_with(close)
            && op > 0
        {
            let id = tok[..op].trim().to_owned();
            let label = tok[op + 1..tok.len() - 1].trim().to_owned();
            return (id, Some((label, diamond)));
        }
    }
    (tok.to_owned(), None)
}

fn parse_mermaid_flowchart(src: &str) -> Option<(Vec<FlowNode>, Vec<FlowEdge>)> {
    let mut order = Vec::<String>::new();
    let mut node_map: HashMap<String, FlowNode> = HashMap::new();
    let mut edges = Vec::new();

    for line in src.lines().skip(1) {
        let t = line.trim();
        if t.is_empty() || t.starts_with("%%") {
            continue;
        }
        if let Some(arrow_pos) = t.find("-->") {
            let left = t[..arrow_pos].trim();
            let mut right = t[arrow_pos + 3..].trim();
            let mut edge_label = None;
            if let Some(rest) = right.strip_prefix('|')
                && let Some(end_bar) = rest.find('|')
            {
                edge_label = Some(rest[..end_bar].trim().to_owned());
                right = rest[end_bar + 1..].trim();
            }

            let (from_id, from_meta) = parse_node_token(left);
            let (to_id, to_meta) = parse_node_token(right);
            for (id, meta) in [(&from_id, from_meta), (&to_id, to_meta)] {
                if !order.contains(id) {
                    order.push(id.clone());
                }
                let entry = node_map.entry(id.clone()).or_insert_with(|| FlowNode {
                    id: id.clone(),
                    label: id.clone(),
                    is_diamond: false,
                    layer: 0,
                    row: 0,
                });
                if let Some((lbl, diamond)) = meta {
                    entry.label = lbl;
                    entry.is_diamond = diamond;
                }
            }
            edges.push(FlowEdge {
                from: from_id,
                to: to_id,
                label: edge_label,
            });
        }
    }

    if order.is_empty() {
        return None;
    }

    for _ in 0..order.len() {
        for edge in &edges {
            let from_layer = node_map.get(&edge.from).map(|n| n.layer).unwrap_or(0);
            if let Some(target) = node_map.get_mut(&edge.to) {
                target.layer = target.layer.max(from_layer + 1);
            }
        }
    }

    let mut layer_counts: HashMap<usize, usize> = HashMap::new();
    let mut nodes = Vec::with_capacity(order.len());
    for id in order {
        if let Some(mut node) = node_map.remove(&id) {
            let count = layer_counts.entry(node.layer).or_insert(0);
            node.row = *count;
            *count += 1;
            nodes.push(node);
        }
    }
    Some((nodes, edges))
}

fn paint_flowchart(
    ui: &mut egui::Ui,
    nodes: &[FlowNode],
    edges: &[FlowEdge],
    top_down: bool,
    theme: Theme,
) {
    let max_layer = nodes.iter().map(|n| n.layer).max().unwrap_or(0) + 1;
    let max_row = nodes.iter().map(|n| n.row).max().unwrap_or(0) + 1;

    let box_w = 138.0_f32;
    let box_h = 40.0_f32;
    let gap_x = 104.0_f32;
    let gap_y = 26.0_f32;
    let pad = 20.0_f32;

    let content_w = if top_down {
        max_row as f32 * (box_w + 32.0) - 32.0 + pad * 2.0
    } else {
        max_layer as f32 * (box_w + gap_x) - gap_x + pad * 2.0
    };
    let content_h = if top_down {
        max_layer as f32 * (box_h + gap_y + 18.0) - gap_y + pad * 2.0
    } else {
        max_row as f32 * (box_h + gap_y) - gap_y + pad * 2.0
    };

    let size = Vec2::new(content_w.max(320.0), content_h.max(110.0));
    diagram_frame(ui, size, theme, |painter, rect| {
        let mut rects: HashMap<&str, Rect> = HashMap::new();
        for node in nodes {
            let pos = if top_down {
                Pos2::new(
                    rect.left() + pad + node.row as f32 * (box_w + 32.0),
                    rect.top() + pad + node.layer as f32 * (box_h + gap_y + 18.0),
                )
            } else {
                Pos2::new(
                    rect.left() + pad + node.layer as f32 * (box_w + gap_x),
                    rect.top() + pad + node.row as f32 * (box_h + gap_y),
                )
            };
            rects.insert(&node.id, Rect::from_min_size(pos, Vec2::new(box_w, box_h)));
        }

        let edge_stroke = Stroke::new(1.5, theme.muted);
        let ui_family = FontFamily::Name("Ui".into());
        let font = FontId::new(12.0, ui_family.clone());
        for edge in edges {
            if let (Some(&r_from), Some(&r_to)) =
                (rects.get(edge.from.as_str()), rects.get(edge.to.as_str()))
            {
                let (p1, p2) = if top_down {
                    (r_from.center_bottom(), r_to.center_top())
                } else {
                    (r_from.right_center(), r_to.left_center())
                };
                painter.line_segment([p1, p2], edge_stroke);
                draw_arrow_head(painter, p1, p2, theme.muted);
                if let Some(lbl) = &edge.label {
                    let mid = Pos2::new((p1.x + p2.x) * 0.5, (p1.y + p2.y) * 0.5 - 8.0);
                    painter.text(
                        mid,
                        Align2::CENTER_CENTER,
                        lbl,
                        FontId::new(10.5, ui_family.clone()),
                        theme.accent,
                    );
                }
            }
        }

        for node in nodes {
            if let Some(&nrect) = rects.get(node.id.as_str()) {
                let stroke_col = if node.is_diamond {
                    theme.accent
                } else {
                    theme.border
                };
                painter.rect(
                    nrect,
                    CornerRadius::same(if node.is_diamond { 16 } else { 6 }),
                    theme.surface_alt,
                    Stroke::new(1.5, stroke_col),
                    StrokeKind::Inside,
                );
                painter.text(
                    nrect.center(),
                    Align2::CENTER_CENTER,
                    &node.label,
                    font.clone(),
                    theme.text,
                );
            }
        }
    });
}

fn parse_mermaid_sequence(src: &str) -> Option<(Vec<String>, Vec<SeqMsg>)> {
    let mut participants = Vec::<String>::new();
    let mut msgs = Vec::new();

    for line in src.lines().skip(1) {
        let t = line.trim();
        if t.is_empty() || t.starts_with("%%") {
            continue;
        }
        if let Some(p) = t.strip_prefix("participant ") {
            let name = p.trim().to_owned();
            if !name.is_empty() && !participants.contains(&name) {
                participants.push(name);
            }
            continue;
        }
        if let Some((lhs, msg_text)) = t.split_once(':') {
            let (arrow, dashed) = if lhs.contains("-->>") {
                ("-->>", true)
            } else if lhs.contains("->>") {
                ("->>", false)
            } else {
                continue;
            };
            if let Some((from, to)) = lhs.split_once(arrow) {
                let from = from.trim().to_owned();
                let to = to.trim().to_owned();
                for p in [&from, &to] {
                    if !participants.contains(p) {
                        participants.push(p.clone());
                    }
                }
                msgs.push(SeqMsg {
                    from,
                    to,
                    text: msg_text.trim().to_owned(),
                    dashed,
                });
            }
        }
    }

    if participants.is_empty() || msgs.is_empty() {
        None
    } else {
        Some((participants, msgs))
    }
}

fn paint_sequence_diagram(
    ui: &mut egui::Ui,
    participants: &[String],
    msgs: &[SeqMsg],
    theme: Theme,
) {
    let col_step = 175.0_f32;
    let box_w = 104.0_f32;
    let box_h = 30.0_f32;
    let row_step = 42.0_f32;
    let pad = 20.0_f32;

    let total_w = (participants.len() as f32 * col_step).max(360.0) + pad * 2.0;
    let total_h = pad * 2.0 + box_h + msgs.len() as f32 * row_step + 24.0;

    diagram_frame(ui, Vec2::new(total_w, total_h), theme, |painter, rect| {
        let ui_family = FontFamily::Name("Ui".into());
        let mut col_x: HashMap<&str, f32> = HashMap::new();
        for (idx, p) in participants.iter().enumerate() {
            let cx = rect.left() + pad + box_w * 0.5 + idx as f32 * col_step;
            col_x.insert(p.as_str(), cx);
            let p_rect = Rect::from_center_size(
                Pos2::new(cx, rect.top() + pad + box_h * 0.5),
                Vec2::new(box_w, box_h),
            );
            painter.rect(
                p_rect,
                CornerRadius::same(5),
                theme.surface_alt,
                Stroke::new(1.2, theme.accent),
                StrokeKind::Inside,
            );
            painter.text(
                p_rect.center(),
                Align2::CENTER_CENTER,
                p,
                FontId::new(12.0, ui_family.clone()),
                theme.text,
            );
            painter.line_segment(
                [
                    Pos2::new(cx, p_rect.bottom()),
                    Pos2::new(cx, rect.bottom() - pad),
                ],
                Stroke::new(1.0, theme.border),
            );
        }

        for (idx, msg) in msgs.iter().enumerate() {
            if let (Some(&x1), Some(&x2)) =
                (col_x.get(msg.from.as_str()), col_x.get(msg.to.as_str()))
            {
                let y = rect.top() + pad + box_h + 28.0 + idx as f32 * row_step;
                let p1 = Pos2::new(x1, y);
                let p2 = Pos2::new(x2, y);
                let col = if msg.dashed {
                    theme.muted
                } else {
                    theme.accent
                };
                painter.line_segment([p1, p2], Stroke::new(1.5, col));
                draw_arrow_head(painter, p1, p2, col);
                painter.text(
                    Pos2::new((x1 + x2) * 0.5, y - 10.0),
                    Align2::CENTER_CENTER,
                    &msg.text,
                    FontId::new(11.0, ui_family.clone()),
                    theme.text,
                );
            }
        }
    });
}

fn draw_arrow_head(painter: &egui::Painter, from: Pos2, to: Pos2, color: Color32) {
    let dir = (to - from).normalized();
    if dir == Vec2::ZERO {
        return;
    }
    let perp = Vec2::new(-dir.y, dir.x);
    let tip = to;
    let left = tip - dir * 7.0 + perp * 4.0;
    let right = tip - dir * 7.0 - perp * 4.0;
    painter.line_segment([left, tip], Stroke::new(1.5, color));
    painter.line_segment([right, tip], Stroke::new(1.5, color));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mermaid_flowchart_and_sequence() {
        let fc = "flowchart LR\nA[Start] --> B{Check}\nB -->|Yes| C[Done]";
        let (nodes, edges) = parse_mermaid_flowchart(fc).expect("flowchart parses");
        assert_eq!(nodes.len(), 3);
        assert_eq!(edges.len(), 2);

        let seq = "sequenceDiagram\nUser->>Viewer: Open\nViewer-->>User: Show";
        let (parts, msgs) = parse_mermaid_sequence(seq).expect("sequence parses");
        assert_eq!(parts.len(), 2);
        assert_eq!(msgs.len(), 2);
    }
}
