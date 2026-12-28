//! A deterministic hierarchical map: area = indexed source lines, hue = current-side hunk share.
use crate::{
    changes::ChangeLens,
    model::{Graph, Id, Kind, Relation},
};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::Line,
    widgets::{Block, Borders, Paragraph},
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Metric {
    pub lines: usize,
    pub files: usize,
    pub changed: Option<usize>,
}

/// Cardinal movement is based on the rectangles actually rendered, never
/// the order of module weights. Prefer candidates whose perpendicular
/// projection overlaps the selected tile, then the closest edges.
#[derive(Clone, Copy, Debug)]
pub(super) enum MapDirection {
    Left,
    Right,
    Up,
    Down,
}

pub(super) fn neighbor(tiles: &[(Id, Rect)], selected: Id, direction: MapDirection) -> Option<Id> {
    let origin = tiles.iter().find(|(id, _)| *id == selected)?.1;
    let axes = |r: Rect| {
        let x = (i32::from(r.x), i32::from(r.right()));
        // Rows occupy about twice the physical space of columns.
        let y = (2 * i32::from(r.y), 2 * i32::from(r.bottom()));
        match direction {
            MapDirection::Left => ((-x.1, -x.0), y),
            MapDirection::Right => (x, y),
            MapDirection::Up => ((-y.1, -y.0), x),
            MapDirection::Down => (y, x),
        }
    };
    let (primary, cross) = axes(origin);
    tiles
        .iter()
        .filter_map(|&(id, rect)| {
            if id == selected {
                return None;
            }
            let (p, c) = axes(rect);
            let forward = p.0 + p.1 - primary.0 - primary.1;
            if forward <= 0 {
                return None;
            }
            let primary_gap = (p.0 - primary.1).max(0);
            let cross_gap = (c.0 - cross.1).max(cross.0 - c.1).max(0);
            let aligned = c.0 < cross.1 && cross.0 < c.1;
            let cross_center = (c.0 + c.1 - cross.0 - cross.1).abs();
            Some((
                (!aligned, primary_gap + cross_gap, cross_center, forward, id),
                id,
            ))
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, id)| id)
}

pub(super) struct ProductMap {
    metrics: BTreeMap<Id, Metric>,
}
impl ProductMap {
    pub(super) fn new(graph: &Graph, changes: Option<&ChangeLens>) -> Self {
        let mut children = BTreeMap::<Id, Vec<Id>>::new();
        for e in graph.edges() {
            if e.relation == Relation::Contains
                && graph.nodes[e.to].kind == Kind::Module
                && matches!(graph.nodes[e.from].kind, Kind::Product | Kind::Module)
            {
                children.entry(e.from).or_default().push(e.to);
            }
        }
        let mut map = Self {
            metrics: BTreeMap::new(),
        };
        map.collect(graph, changes, &children, 0);
        map
    }
    fn collect(
        &mut self,
        graph: &Graph,
        changes: Option<&ChangeLens>,
        children: &BTreeMap<Id, Vec<Id>>,
        id: Id,
    ) -> Metric {
        if let Some(metric) = self.metrics.get(&id) {
            return *metric;
        }
        let mut metric = Metric {
            changed: changes.map(|_| 0),
            ..Metric::default()
        };
        // Only source modules have a file location; directories aggregate their descendants.
        if let Some(loc) = &graph.nodes[id].location {
            metric.lines = loc.end_line.saturating_sub(loc.line).saturating_add(1);
            metric.files = 1;
            metric.changed = changes.and_then(|c| c.changed_line_count(loc));
        }
        self.metrics.insert(id, metric);
        for &child in children.get(&id).into_iter().flatten() {
            let m = self.collect(graph, changes, children, child);
            metric.lines += m.lines;
            metric.files += m.files;
            metric.changed = metric.changed.zip(m.changed).map(|(a, b)| a + b);
        }
        self.metrics.insert(id, metric);
        metric
    }
    pub(super) fn metric(&self, id: Id) -> Metric {
        self.metrics.get(&id).copied().unwrap_or_default()
    }
    pub(super) fn sorted(&self, graph: &Graph, mut ids: Vec<Id>) -> Vec<Id> {
        ids.sort_by_key(|&id| {
            (
                std::cmp::Reverse(self.metric(id).lines),
                &graph.nodes[id].name,
                id,
            )
        });
        ids
    }
    fn tiles(&self, area: Rect, ids: &[Id]) -> Vec<(Id, Rect)> {
        let mut tiles = Vec::new();
        let weights: Vec<_> = ids
            .iter()
            .map(|&id| (id, self.metric(id).lines.max(1)))
            .collect();
        split(area, &weights, &mut tiles);
        tiles
    }
    pub(super) fn visible_tiles(&self, area: Rect, ids: &[Id]) -> Vec<(Id, Rect)> {
        self.tiles(Block::default().borders(Borders::ALL).inner(area), ids)
    }
    pub(super) fn draw(
        &self,
        frame: &mut Frame,
        area: Rect,
        graph: &Graph,
        ids: &[Id],
        selected: Option<Id>,
        title: &str,
    ) {
        let outer = Block::default()
            .title(title.to_owned())
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::DarkGray));
        frame.render_widget(outer, area);
        for (id, tile) in self.visible_tiles(area, ids) {
            let metric = self.metric(id);
            let active = selected == Some(id);
            let (bg, fg) = colors(metric);
            let style = Style::default().bg(bg).fg(fg);
            // Cells too narrow for a useful label still convey area and color.
            if tile.width < 5 || tile.height < 2 {
                let tiny = if active { "›" } else { "" };
                frame.render_widget(
                    Paragraph::new(tiny).style(if active {
                        Style::default().fg(Color::Black).bg(Color::Cyan)
                    } else {
                        style
                    }),
                    tile,
                );
                continue;
            }
            let text = vec![
                Line::styled(
                    graph.nodes[id].name.clone(),
                    style.add_modifier(Modifier::BOLD),
                ),
                Line::styled(format!("{} lines", metric.lines), style),
                Line::styled(
                    match metric.changed {
                        Some(n) if n > 0 => format!("{} edited", n),
                        Some(_) => "0 edited".into(),
                        None => "? edited".into(),
                    },
                    style,
                ),
            ];
            let mut widget = Paragraph::new(text).style(style);
            if tile.width >= 3 && tile.height >= 3 {
                widget = widget.block(
                    Block::default()
                        .borders(Borders::ALL)
                        .style(style)
                        .border_style(
                            Style::default()
                                .fg(if active { Color::Cyan } else { fg })
                                .bg(bg),
                        ),
                );
            } else if active {
                widget = widget.style(Style::default().fg(Color::Black).bg(Color::Cyan));
            }
            frame.render_widget(widget, tile);
        }
    }
}

pub(super) fn legend() -> Line<'static> {
    use ratatui::text::Span;
    Line::from(
        [
            (Some(0), "0%"),
            (Some(1), "<1%"),
            (Some(100), "1%+"),
            (Some(1000), "10%+"),
            (Some(5000), "50%+"),
            (None, "?"),
        ]
        .into_iter()
        .flat_map(|(changed, label)| {
            let (bg, fg) = colors(Metric {
                lines: 10000,
                files: 1,
                changed,
            });
            [
                Span::styled(label, Style::default().bg(bg).fg(fg)),
                Span::raw(" "),
            ]
        })
        .collect::<Vec<_>>(),
    )
}

fn colors(metric: Metric) -> (Color, Color) {
    match metric.changed {
        None => (Color::Rgb(38, 43, 56), Color::Rgb(156, 163, 175)),
        Some(0) => (Color::Rgb(33, 53, 56), Color::Rgb(220, 238, 232)),
        Some(n) => {
            let percent = n as f64 / metric.lines.max(1) as f64;
            if percent < 0.01 {
                (Color::Rgb(89, 66, 37), Color::White)
            } else if percent < 0.1 {
                (Color::Rgb(143, 83, 30), Color::White)
            } else if percent < 0.5 {
                (Color::Rgb(212, 128, 41), Color::Black)
            } else {
                (Color::Rgb(255, 183, 72), Color::Black)
            }
        }
    }
}

// Recursive binary partition, longer physical axis first (terminal cells are
// roughly twice as tall as they are wide). Rounding never overlaps rectangles.
fn split(area: Rect, weights: &[(Id, usize)], out: &mut Vec<(Id, Rect)>) {
    if weights.is_empty() || area.width == 0 || area.height == 0 {
        return;
    }
    if weights.len() == 1 || (area.width == 1 && area.height == 1) {
        out.push((weights[0].0, area));
        return;
    }
    let total: usize = weights.iter().map(|(_, w)| *w).sum();
    let mut sum = 0usize;
    let mut best = (usize::MAX, 1, weights[0].1);
    for (i, &(_, w)) in weights.iter().enumerate().take(weights.len() - 1) {
        sum += w;
        let distance = total.abs_diff(sum.saturating_mul(2));
        if distance < best.0 {
            best = (distance, i + 1, sum);
        }
    }
    let vertical =
        area.width > 1 && (area.height == 1 || u32::from(area.width) >= 2 * u32::from(area.height));
    let span = if vertical { area.width } else { area.height };
    let first =
        ((f64::from(span) * best.2 as f64 / total as f64).round() as u16).clamp(1, span - 1);
    let (a, b) = if vertical {
        (
            Rect::new(area.x, area.y, first, area.height),
            Rect::new(area.x + first, area.y, area.width - first, area.height),
        )
    } else {
        (
            Rect::new(area.x, area.y, area.width, first),
            Rect::new(area.x, area.y + first, area.width, area.height - first),
        )
    };
    split(a, &weights[..best.1], out);
    split(b, &weights[best.1..], out);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Location;
    #[test]
    fn aggregates_leaf_source_once_and_weights_area() {
        let mut g = Graph::new("demo".into());
        let dir = g.add(Kind::Module, "large".into(), String::new(), None);
        let add = |g: &mut Graph, name: &str, n| {
            g.add(
                Kind::Module,
                name.into(),
                String::new(),
                Some(Location {
                    path: format!("{name}.rs"),
                    line: 1,
                    end_line: n,
                }),
            )
        };
        let large = add(&mut g, "main", 90);
        let small = add(&mut g, "small", 10);
        g.link(0, dir, Relation::Contains);
        g.link(dir, large, Relation::Contains);
        g.link(0, small, Relation::Contains);
        let map = ProductMap::new(&g, None);
        assert_eq!(
            map.metric(0),
            Metric {
                lines: 100,
                files: 2,
                changed: None
            }
        );
        assert_eq!(map.metric(dir).lines, 90);
        let ids = map.sorted(&g, vec![small, dir]);
        assert_eq!(ids, vec![dir, small]);
        let tiles = map.tiles(Rect::new(0, 0, 100, 20), &ids);
        assert_eq!(tiles[0].1.width, 90);
        assert_eq!(tiles[1].1.width, 10);
        assert_ne!(tiles[0].1, tiles[1].1);
    }
    #[test]
    fn cardinal_selection_prefers_aligned_tiles_and_never_wraps() {
        use MapDirection::*;
        let tiles = [
            (1, Rect::new(0, 0, 20, 10)),
            (2, Rect::new(20, 0, 10, 5)),
            (3, Rect::new(20, 5, 10, 5)),
            (4, Rect::new(0, 10, 20, 5)),
            (5, Rect::new(20, 10, 10, 5)),
        ];
        assert_eq!(neighbor(&tiles, 2, Down), Some(3));
        assert_eq!(neighbor(&tiles, 3, Up), Some(2));
        assert_eq!(neighbor(&tiles, 2, Left), Some(1));
        assert_eq!(neighbor(&tiles, 4, Right), Some(5));
        assert_eq!(neighbor(&tiles, 4, Up), Some(1));
        assert_eq!(neighbor(&tiles, 1, Down), Some(4));
        assert_eq!(neighbor(&tiles, 2, Right), None);
        assert_eq!(neighbor(&tiles, 1, Left), None);
        assert_eq!(neighbor(&tiles, 99, Left), None);
    }
    #[test]
    fn tiny_terminal_does_not_overlap_or_panic() {
        let mut out = Vec::new();
        split(Rect::new(0, 0, 1, 2), &[(1, 10), (2, 1), (3, 1)], &mut out);
        assert_eq!(out.len(), 2);
        assert_ne!(out[0].1, out[1].1);
    }
}
