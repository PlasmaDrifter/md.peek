//! Native pure-Rust Mermaid diagram parser and `egui::Painter` renderer.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Shape, Stroke, StrokeKind,
    Vec2,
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
pub fn render_mermaid_block(ui: &mut egui::Ui, src: &str, theme: Theme, zoom_factor: f32) {
    let trimmed = src.trim();
    let first = trimmed.lines().next().unwrap_or("").trim();
    let scale = zoom_factor.clamp(0.6, 2.5);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    trimmed.hash(&mut hasher);
    let salt = hasher.finish();

    if first.starts_with("flowchart") || first.starts_with("graph") {
        let top_down = first.contains("TD") || first.contains("TB");
        if let Some((nodes, edges)) = parse_mermaid_flowchart(trimmed) {
            paint_flowchart(ui, &nodes, &edges, top_down, theme, scale, salt);
            return;
        }
    } else if first.starts_with("sequenceDiagram")
        && let Some((participants, msgs)) = parse_mermaid_sequence(trimmed)
    {
        paint_sequence_diagram(ui, &participants, &msgs, theme, scale, salt);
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
    salt: u64,
    draw_fn: impl FnOnce(&egui::Painter, Rect),
) {
    egui::Frame::new()
        .fill(theme.surface)
        .stroke(Stroke::new(1.0, theme.border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(4))
        .show(ui, |ui| {
            egui::ScrollArea::horizontal()
                .id_salt(("mdpeek_mermaid", salt))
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

fn register_flow_node(
    order: &mut Vec<String>,
    node_map: &mut HashMap<String, FlowNode>,
    id: &str,
    meta: Option<(String, bool)>,
) {
    if !node_map.contains_key(id) {
        order.push(id.to_owned());
        node_map.insert(
            id.to_owned(),
            FlowNode {
                id: id.to_owned(),
                label: id.to_owned(),
                is_diamond: false,
                layer: 0,
                row: 0,
            },
        );
    }
    if let Some((lbl, diamond)) = meta
        && let Some(entry) = node_map.get_mut(id)
    {
        entry.label = lbl;
        entry.is_diamond = diamond;
    }
}

fn dag_edges_without_cycles(order: &[String], edges: &[FlowEdge]) -> Vec<(String, String)> {
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut in_deg: HashMap<&str, usize> = order.iter().map(|id| (id.as_str(), 0)).collect();
    for edge in edges {
        if edge.from == edge.to {
            continue;
        }
        adj.entry(edge.from.as_str())
            .or_default()
            .push(edge.to.as_str());
        *in_deg.entry(edge.to.as_str()).or_insert(0) += 1;
    }

    // 0 = unvisited, 1 = on recursion stack, 2 = finished
    let mut state: HashMap<&str, u8> = HashMap::new();
    let mut dag = Vec::with_capacity(edges.len());
    let mut roots: Vec<&str> = order
        .iter()
        .map(String::as_str)
        .filter(|id| in_deg.get(id).copied().unwrap_or(0) == 0)
        .collect();
    for id in order {
        if !roots.contains(&id.as_str()) {
            roots.push(id.as_str());
        }
    }

    fn dfs<'a>(
        u: &'a str,
        adj: &HashMap<&'a str, Vec<&'a str>>,
        state: &mut HashMap<&'a str, u8>,
        dag: &mut Vec<(String, String)>,
    ) {
        state.insert(u, 1);
        if let Some(neighbors) = adj.get(u) {
            for &v in neighbors {
                let st = state.get(v).copied().unwrap_or(0);
                if st == 1 {
                    continue; // Back-edge closes a cycle; skip during layering.
                }
                dag.push((u.to_owned(), v.to_owned()));
                if st == 0 {
                    dfs(v, adj, state, dag);
                }
            }
        }
        state.insert(u, 2);
    }

    for root in roots {
        if state.get(root).copied().unwrap_or(0) == 0 {
            dfs(root, &adj, &mut state, &mut dag);
        }
    }
    dag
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
        let segments: Vec<&str> = t.split("-->").collect();
        if segments.len() < 2 {
            continue;
        }

        let (mut prev_id, prev_meta) = parse_node_token(segments[0]);
        register_flow_node(&mut order, &mut node_map, &prev_id, prev_meta);

        for raw_seg in &segments[1..] {
            let mut right = raw_seg.trim();
            let mut edge_label = None;
            if let Some(rest) = right.strip_prefix('|')
                && let Some(end_bar) = rest.find('|')
            {
                edge_label = Some(rest[..end_bar].trim().to_owned());
                right = rest[end_bar + 1..].trim();
            }
            let (next_id, next_meta) = parse_node_token(right);
            if next_id.is_empty() {
                continue;
            }
            register_flow_node(&mut order, &mut node_map, &next_id, next_meta);
            edges.push(FlowEdge {
                from: prev_id,
                to: next_id.clone(),
                label: edge_label,
            });
            prev_id = next_id;
        }
    }

    if order.is_empty() {
        return None;
    }

    let dag_edges = dag_edges_without_cycles(&order, &edges);
    for _ in 0..order.len() {
        let mut changed = false;
        for (from, to) in &dag_edges {
            let from_layer = node_map.get(from).map(|n| n.layer).unwrap_or(0);
            if let Some(target) = node_map.get_mut(to)
                && from_layer + 1 > target.layer
            {
                target.layer = from_layer + 1;
                changed = true;
            }
        }
        if !changed {
            break;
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
    scale: f32,
    salt: u64,
) {
    let ui_family = FontFamily::Name("Ui".into());
    let font = FontId::new(12.0 * scale, ui_family.clone());
    let edge_font = FontId::new(10.5 * scale, ui_family);

    let min_box_w = 104.0 * scale;
    let max_box_w = 260.0 * scale;
    let box_pad_x = 20.0 * scale;
    let box_h = 40.0 * scale;
    let pad = 20.0 * scale;
    let gap_layer_x = 84.0 * scale;
    let gap_layer_y = 44.0 * scale;
    let gap_row_x = 32.0 * scale;
    let gap_row_y = 26.0 * scale;

    let mut node_sizes: HashMap<&str, Vec2> = HashMap::with_capacity(nodes.len());
    let mut layer_max_w: HashMap<usize, f32> = HashMap::new();
    let mut col_max_w: HashMap<usize, f32> = HashMap::new();

    ui.fonts_mut(|f| {
        for node in nodes {
            let text_w = f
                .layout_no_wrap(node.label.clone(), font.clone(), theme.text)
                .size()
                .x;
            let w = (text_w + box_pad_x).clamp(min_box_w, max_box_w);
            node_sizes.insert(node.id.as_str(), Vec2::new(w, box_h));
            if top_down {
                let entry = col_max_w.entry(node.row).or_insert(min_box_w);
                *entry = entry.max(w);
            } else {
                let entry = layer_max_w.entry(node.layer).or_insert(min_box_w);
                *entry = entry.max(w);
            }
        }
    });

    let num_layers = nodes.iter().map(|n| n.layer).max().unwrap_or(0) + 1;
    let num_rows = nodes.iter().map(|n| n.row).max().unwrap_or(0) + 1;

    let mut layer_offsets = vec![0.0_f32; num_layers];
    let mut col_offsets = vec![0.0_f32; num_rows];
    let (content_w, content_h) = if top_down {
        let mut x = pad;
        for (c, offset) in col_offsets.iter_mut().enumerate() {
            *offset = x;
            x += col_max_w.get(&c).copied().unwrap_or(min_box_w) + gap_row_x;
        }
        let w = (x - gap_row_x + pad).max(320.0 * scale);
        let h = (num_layers as f32 * (box_h + gap_layer_y) - gap_layer_y + pad * 2.0)
            .max(110.0 * scale);
        (w, h)
    } else {
        let mut x = pad;
        for (l, offset) in layer_offsets.iter_mut().enumerate() {
            *offset = x;
            x += layer_max_w.get(&l).copied().unwrap_or(min_box_w) + gap_layer_x;
        }
        let w = (x - gap_layer_x + pad).max(320.0 * scale);
        let h = (num_rows as f32 * (box_h + gap_row_y) - gap_row_y + pad * 2.0).max(110.0 * scale);
        (w, h)
    };

    let size = Vec2::new(content_w, content_h);
    diagram_frame(ui, size, theme, salt, |painter, rect| {
        let mut rects: HashMap<&str, Rect> = HashMap::with_capacity(nodes.len());
        for node in nodes {
            let nsize = node_sizes
                .get(node.id.as_str())
                .copied()
                .unwrap_or(Vec2::new(min_box_w, box_h));
            let pos = if top_down {
                let col_w = col_max_w.get(&node.row).copied().unwrap_or(min_box_w);
                Pos2::new(
                    rect.left() + col_offsets[node.row] + (col_w - nsize.x) * 0.5,
                    rect.top() + pad + node.layer as f32 * (box_h + gap_layer_y),
                )
            } else {
                let lw = layer_max_w.get(&node.layer).copied().unwrap_or(min_box_w);
                Pos2::new(
                    rect.left() + layer_offsets[node.layer] + (lw - nsize.x) * 0.5,
                    rect.top() + pad + node.row as f32 * (box_h + gap_row_y),
                )
            };
            rects.insert(&node.id, Rect::from_min_size(pos, nsize));
        }

        let edge_stroke = Stroke::new(1.5, theme.muted);
        for edge in edges {
            if let (Some(&r_from), Some(&r_to)) =
                (rects.get(edge.from.as_str()), rects.get(edge.to.as_str()))
            {
                let (p1, p2) = if edge.from == edge.to {
                    let top = r_from.center_top();
                    let loop_h = 16.0 * scale;
                    let loop_w = 18.0 * scale;
                    let pts = [
                        Pos2::new(top.x - loop_w * 0.5, top.y),
                        Pos2::new(top.x - loop_w * 0.5, top.y - loop_h),
                        Pos2::new(top.x + loop_w * 0.5, top.y - loop_h),
                        Pos2::new(top.x + loop_w * 0.5, top.y),
                    ];
                    painter.add(Shape::line(pts.to_vec(), edge_stroke));
                    draw_arrow_head(painter, pts[2], pts[3], theme.muted);
                    (pts[1], pts[2])
                } else {
                    let (p1, p2) = if top_down {
                        (r_from.center_bottom(), r_to.center_top())
                    } else {
                        (r_from.right_center(), r_to.left_center())
                    };
                    painter.line_segment([p1, p2], edge_stroke);
                    draw_arrow_head(painter, p1, p2, theme.muted);
                    (p1, p2)
                };
                if let Some(lbl) = &edge.label {
                    let mid = Pos2::new((p1.x + p2.x) * 0.5, (p1.y + p2.y) * 0.5 - 8.0 * scale);
                    painter.text(
                        mid,
                        Align2::CENTER_CENTER,
                        lbl,
                        edge_font.clone(),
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
                let box_painter = painter.with_clip_rect(nrect.shrink(3.0));
                box_painter.text(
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
    let mut seen: HashSet<String> = HashSet::new();
    let mut msgs = Vec::new();

    for line in src.lines().skip(1) {
        let t = line.trim();
        if t.is_empty() || t.starts_with("%%") {
            continue;
        }
        if let Some(p) = t.strip_prefix("participant ") {
            let name = p.trim();
            if !name.is_empty() && seen.insert(name.to_owned()) {
                participants.push(name.to_owned());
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
                    if seen.insert(p.clone()) {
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
    scale: f32,
    salt: u64,
) {
    let ui_family = FontFamily::Name("Ui".into());
    let part_font = FontId::new(12.0 * scale, ui_family.clone());
    let msg_font = FontId::new(11.0 * scale, ui_family);

    let min_box_w = 104.0 * scale;
    let max_box_w = 220.0 * scale;
    let box_h = 30.0 * scale;
    let row_step = 42.0 * scale;
    let pad = 20.0 * scale;
    let col_gap = 64.0 * scale;

    let box_widths: Vec<f32> = ui.fonts_mut(|f| {
        participants
            .iter()
            .map(|p| {
                let w = f
                    .layout_no_wrap(p.clone(), part_font.clone(), theme.text)
                    .size()
                    .x;
                (w + 20.0 * scale).clamp(min_box_w, max_box_w)
            })
            .collect()
    });

    let mut centers_rel = Vec::with_capacity(participants.len());
    let mut cursor_x = pad;
    for &bw in &box_widths {
        centers_rel.push(cursor_x + bw * 0.5);
        cursor_x += bw + col_gap;
    }
    let last_extra = if msgs.iter().any(|m| m.from == m.to) {
        36.0 * scale
    } else {
        0.0
    };
    let total_w = (cursor_x - col_gap + pad + last_extra).max(360.0 * scale);
    let total_h = pad * 2.0 + box_h + msgs.len() as f32 * row_step + 24.0 * scale;

    diagram_frame(
        ui,
        Vec2::new(total_w, total_h),
        theme,
        salt,
        |painter, rect| {
            let mut col_x: HashMap<&str, f32> = HashMap::with_capacity(participants.len());
            for (idx, p) in participants.iter().enumerate() {
                let cx = rect.left() + centers_rel[idx];
                let bw = box_widths[idx];
                col_x.insert(p.as_str(), cx);
                let p_rect = Rect::from_center_size(
                    Pos2::new(cx, rect.top() + pad + box_h * 0.5),
                    Vec2::new(bw, box_h),
                );
                painter.rect(
                    p_rect,
                    CornerRadius::same(5),
                    theme.surface_alt,
                    Stroke::new(1.2, theme.accent),
                    StrokeKind::Inside,
                );
                painter.with_clip_rect(p_rect.shrink(3.0)).text(
                    p_rect.center(),
                    Align2::CENTER_CENTER,
                    p,
                    part_font.clone(),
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
                    let y = rect.top() + pad + box_h + 28.0 * scale + idx as f32 * row_step;
                    let col = if msg.dashed {
                        theme.muted
                    } else {
                        theme.accent
                    };
                    let stroke = Stroke::new(1.5, col);

                    if msg.from == msg.to {
                        let loop_w = 34.0 * scale;
                        let loop_h = 18.0 * scale;
                        let pts = [
                            Pos2::new(x1, y - loop_h * 0.5),
                            Pos2::new(x1 + loop_w, y - loop_h * 0.5),
                            Pos2::new(x1 + loop_w, y + loop_h * 0.5),
                            Pos2::new(x1, y + loop_h * 0.5),
                        ];
                        if msg.dashed {
                            painter.extend(Shape::dashed_line(&pts, stroke, 6.0, 4.0));
                        } else {
                            painter.add(Shape::line(pts.to_vec(), stroke));
                        }
                        draw_arrow_head(painter, pts[2], pts[3], col);
                        painter.text(
                            Pos2::new(x1 + loop_w + 6.0 * scale, y),
                            Align2::LEFT_CENTER,
                            &msg.text,
                            msg_font.clone(),
                            theme.text,
                        );
                    } else {
                        let p1 = Pos2::new(x1, y);
                        let p2 = Pos2::new(x2, y);
                        if msg.dashed {
                            painter.extend(Shape::dashed_line(&[p1, p2], stroke, 6.0, 4.0));
                        } else {
                            painter.line_segment([p1, p2], stroke);
                        }
                        draw_arrow_head(painter, p1, p2, col);
                        painter.text(
                            Pos2::new((x1 + x2) * 0.5, y - 10.0 * scale),
                            Align2::CENTER_CENTER,
                            &msg.text,
                            msg_font.clone(),
                            theme.text,
                        );
                    }
                }
            }
        },
    );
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

    #[test]
    fn flowchart_handles_cycles_self_loops_and_chains() {
        let fc = "flowchart LR\nA --> B --> C\nB --> A\nC --> C";
        let (nodes, edges) = parse_mermaid_flowchart(fc).expect("cyclic flowchart parses");
        assert_eq!(nodes.len(), 3);
        assert_eq!(edges.len(), 4);
        let max_layer = nodes.iter().map(|n| n.layer).max().unwrap_or(0);
        assert!(max_layer <= 2, "expected compact layers, got {max_layer}");
    }
}
