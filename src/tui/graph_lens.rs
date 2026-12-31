use super::workspace::{Workspace, graph_columns};
use crate::model::{Graph, Id, Kind, Relation};
use ratatui::{
    Frame,
    layout::{Alignment, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap},
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Side {
    Incoming,
    Outgoing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    Group(String, usize),
    Module(Id),
}

struct GraphPosition {
    anchor: Id,
    focus: usize,
    selected: [usize; 2],
    expanded: BTreeSet<(Side, String)>,
}

pub(super) struct GraphLens {
    anchor: Id,
    focus: usize,
    selected: [usize; 2],
    expanded: BTreeSet<(Side, String)>,
    history: Vec<GraphPosition>,
}

pub(super) fn initial_anchor(graph: &Graph) -> Option<Id> {
    let mut degree = BTreeMap::<Id, usize>::new();
    for e in graph.edges() {
        if e.relation == Relation::Imports {
            *degree.entry(e.from).or_default() += 1;
            *degree.entry(e.to).or_default() += 1;
        }
    }
    degree
        .into_iter()
        .filter(|(id, _)| graph.nodes()[*id].kind == Kind::Module)
        .max_by_key(|(id, n)| (*n, std::cmp::Reverse(*id)))
        .map(|(id, _)| id)
        .or_else(|| graph.of_kind(Kind::Module).first().copied())
}

fn group_path(graph: &Graph, id: Id) -> String {
    graph.nodes()[id]
        .location
        .as_ref()
        .map(|loc| loc.path.rsplit_once('/').map_or(".", |(parent, _)| parent))
        .unwrap_or("(no source path)")
        .to_owned()
}

fn group_label(path: &str) -> &str {
    // Preserve the full group identity; compact only its displayed label.
    path.rmatch_indices('/')
        .nth(1)
        .map_or(path, |(i, _)| &path[i + 1..])
}

impl GraphLens {
    pub(super) fn new(anchor: Id) -> Self {
        Self {
            anchor,
            focus: 1,
            selected: [0; 2],
            expanded: BTreeSet::new(),
            history: Vec::new(),
        }
    }
    fn neighbors(&self, graph: &Graph, side: Side) -> Vec<Id> {
        match side {
            Side::Incoming => graph.incoming(self.anchor, Relation::Imports),
            Side::Outgoing => graph.outgoing(self.anchor, Relation::Imports),
        }
    }
    fn groups(&self, graph: &Graph, side: Side) -> BTreeMap<String, Vec<Id>> {
        let mut groups = BTreeMap::<String, Vec<Id>>::new();
        for id in self.neighbors(graph, side) {
            groups.entry(group_path(graph, id)).or_default().push(id);
        }
        for ids in groups.values_mut() {
            ids.sort_by_key(|&id| (&graph.nodes()[id].name, id));
        }
        groups
    }
    fn rows(&self, graph: &Graph, side: Side) -> Vec<Row> {
        let mut rows = Vec::new();
        for (path, ids) in self.groups(graph, side) {
            rows.push(Row::Group(path.clone(), ids.len()));
            if self.expanded.contains(&(side, path)) {
                rows.extend(ids.into_iter().map(Row::Module));
            }
        }
        rows
    }
    fn active_side(&self) -> Option<(Side, usize)> {
        match self.focus {
            0 => Some((Side::Incoming, 0)),
            2 => Some((Side::Outgoing, 1)),
            _ => None,
        }
    }
    pub(super) fn selected_module(&self, graph: &Graph) -> Option<Id> {
        let Some((side, index)) = self.active_side() else {
            return Some(self.anchor);
        };
        match self.rows(graph, side).get(self.selected[index]) {
            Some(Row::Module(id)) => Some(*id),
            _ => None,
        }
    }
    pub(super) fn group_detail(&self, graph: &Graph) -> Option<String> {
        let (side, index) = self.active_side()?;
        match self.rows(graph, side).get(self.selected[index])? {
            Row::Group(path, count) => Some(format!(
                "{path} · {count} module(s) · Enter to expand/collapse"
            )),
            Row::Module(_) => None,
        }
    }
    fn reset(&mut self, anchor: Id) {
        self.anchor = anchor;
        self.focus = 1;
        self.selected = [0; 2];
        self.expanded.clear();
    }
    pub(super) fn move_horizontal(&mut self, delta: i32) {
        self.focus = (self.focus as i32 + delta).clamp(0, 2) as usize;
    }
    pub(super) fn cycle_item(&mut self, graph: &Graph, delta: i32) {
        let [left, right] = [
            self.rows(graph, Side::Incoming).len(),
            self.rows(graph, Side::Outgoing).len(),
        ];
        let total = left + 1 + right;
        let index = match self.focus {
            0 if left > 0 => self.selected[0].min(left - 1),
            2 if right > 0 => left + 1 + self.selected[1].min(right - 1),
            _ => left,
        };
        let next = ((index as i64 + i64::from(delta)).rem_euclid(total as i64)) as usize;
        if next < left {
            self.focus = 0;
            self.selected[0] = next;
        } else if next == left {
            self.focus = 1;
        } else {
            self.focus = 2;
            self.selected[1] = next - left - 1;
        }
    }
    pub(super) fn move_vertical(&mut self, graph: &Graph, delta: i32) {
        if let Some((side, index)) = self.active_side() {
            let len = self.rows(graph, side).len();
            self.selected[index] = (self.selected[index] as i32)
                .saturating_add(delta)
                .clamp(0, len.saturating_sub(1) as i32) as usize;
        }
    }
    pub(super) fn enter(&mut self, graph: &Graph) {
        let Some((side, index)) = self.active_side() else {
            return;
        };
        match self.rows(graph, side).get(self.selected[index]) {
            Some(Row::Group(path, _)) => {
                let key = (side, path.clone());
                if !self.expanded.remove(&key) {
                    self.expanded.insert(key);
                }
            }
            Some(Row::Module(id)) => {
                if self.history.len() == 128 {
                    self.history.remove(0);
                }
                self.history.push(GraphPosition {
                    anchor: self.anchor,
                    focus: self.focus,
                    selected: self.selected,
                    expanded: self.expanded.clone(),
                });
                self.reset(*id);
            }
            None => {}
        }
    }
    pub(super) fn at_center(&self) -> bool {
        self.focus == 1
    }
    pub(super) fn back(&mut self) -> bool {
        if let Some(position) = self.history.pop() {
            self.anchor = position.anchor;
            self.focus = position.focus;
            self.selected = position.selected;
            self.expanded = position.expanded;
            true
        } else {
            false
        }
    }
    pub(super) fn draw(
        &self,
        frame: &mut Frame,
        workspace: Workspace,
        graph: &Graph,
        preview: Vec<Line<'static>>,
        scroll: u16,
    ) {
        // One-hop projection only: never draw disconnected or transitive edges.
        if let Some(area) = workspace.main {
            let columns = graph_columns(area, self.focus);

            if columns[0].width > 0 && columns[0].height > 0 {
                self.draw_side(frame, columns[0], graph, Side::Incoming, 0);
            }
            if columns[4].width > 0 && columns[4].height > 0 {
                self.draw_side(frame, columns[4], graph, Side::Outgoing, 2);
            }
            let incoming = self.neighbors(graph, Side::Incoming).len();
            let outgoing = self.neighbors(graph, Side::Outgoing).len();
            for (i, count) in [(1, incoming), (3, outgoing)] {
                if count != 0 && columns[i].width > 0 && columns[i].height > 0 {
                    frame.render_widget(
                        Paragraph::new("──▶")
                            .style(Style::default().fg(Color::Cyan))
                            .alignment(Alignment::Center),
                        Rect::new(
                            columns[i].x,
                            columns[i].y + columns[i].height / 2,
                            columns[i].width,
                            1,
                        ),
                    );
                }
            }
            if columns[2].width > 0 && columns[2].height > 0 {
                let anchor = &graph.nodes()[self.anchor];
                let mut center =
                    vec![Line::raw(""); columns[2].height.saturating_sub(8) as usize / 2];
                center.extend([
                    Line::styled(
                        anchor.name.clone(),
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Line::raw(""),
                    Line::raw(format!("{incoming} in · {outgoing} out")),
                    Line::raw(""),
                    Line::raw(anchor.location.as_ref().map_or("", |loc| loc.path.as_str())),
                ]);
                frame.render_widget(
                    Paragraph::new(center)
                        .alignment(Alignment::Center)
                        .wrap(Wrap { trim: true })
                        .block(panel("Focus", self.focus == 1)),
                    columns[2],
                );
            }
        }
        if let Some(area) = workspace.inspector {
            frame.render_widget(
                Paragraph::new(preview)
                    .block(panel("Evidence / source", false))
                    .wrap(Wrap { trim: false })
                    .scroll((scroll, 0)),
                area,
            );
        }
    }
    fn draw_side(&self, frame: &mut Frame, area: Rect, graph: &Graph, side: Side, column: usize) {
        let index = usize::from(side == Side::Outgoing);
        let count = self.neighbors(graph, side).len();
        let rows = self.rows(graph, side);
        let items: Vec<_> = rows
            .iter()
            .map(|row| match row {
                Row::Group(path, n) => {
                    let mark = if self.expanded.contains(&(side, path.clone())) {
                        "▾"
                    } else {
                        "▸"
                    };
                    ListItem::new(Line::from(vec![
                        Span::styled(format!("{mark} "), Style::default().fg(Color::Cyan)),
                        Span::raw(format!("{} ({n})", group_label(path))),
                    ]))
                }
                Row::Module(id) => ListItem::new(Line::from(vec![
                    Span::styled("  └ ", Style::default().fg(Color::DarkGray)),
                    Span::raw(graph.nodes()[*id].name.clone()),
                ])),
            })
            .collect();
        let title = match side {
            Side::Incoming => format!("Imported by ({count})"),
            Side::Outgoing => format!("Imports ({count})"),
        };
        let mut state = ListState::default();
        if self.focus == column && !rows.is_empty() {
            state.select(Some(self.selected[index].min(rows.len() - 1)));
        }
        frame.render_stateful_widget(
            List::new(items)
                .block(panel(&title, self.focus == column))
                .highlight_style(Style::default().fg(Color::Black).bg(Color::Cyan))
                .highlight_symbol("› "),
            area,
            &mut state,
        );
    }
}

fn panel(title: &str, focused: bool) -> Block<'_> {
    Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(if focused { Color::Cyan } else { Color::Gray }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Location;
    fn add(graph: &mut Graph, name: &str, path: &str) -> Id {
        graph.add(
            Kind::Module,
            name.into(),
            String::new(),
            Some(Location {
                path: path.into(),
                line: 1,
                end_line: 1,
            }),
        )
    }
    #[test]
    fn group_expand_reanchor_and_back() {
        let mut graph = Graph::new("demo".into());
        let anchor = add(&mut graph, "contract", "src/shared/contract.ts");
        let a = add(&mut graph, "a", "src/features/workspace/a.ts");
        let b = add(&mut graph, "b", "src/features/workspace/b.ts");
        let dep = add(&mut graph, "ipc", "src/platform/ipc.ts");
        graph.link(a, anchor, Relation::Imports);
        graph.link(b, anchor, Relation::Imports);
        graph.link(anchor, dep, Relation::Imports);
        graph.link(a, dep, Relation::Exposes);
        assert_eq!(initial_anchor(&graph), Some(anchor));
        let mut lens = GraphLens::new(anchor);
        assert_eq!(
            lens.rows(&graph, Side::Incoming),
            vec![Row::Group("src/features/workspace".into(), 2)]
        );
        lens.move_horizontal(-1);
        assert_eq!(lens.selected_module(&graph), None);
        lens.enter(&graph);
        assert_eq!(lens.rows(&graph, Side::Incoming).len(), 3);
        lens.move_vertical(&graph, 1);
        assert_eq!(lens.selected_module(&graph), Some(a));
        lens.enter(&graph);
        assert_eq!(lens.selected_module(&graph), Some(a));
        lens.cycle_item(&graph, -1);
        assert_eq!(lens.selected_module(&graph), None); // expanded group
        lens.cycle_item(&graph, 1);
        assert_eq!(lens.selected_module(&graph), Some(a));
        assert_eq!(lens.anchor, a);
        lens.back();
        assert_eq!(lens.anchor, anchor);
        assert_eq!(lens.selected_module(&graph), Some(a));
        lens.cycle_item(&graph, -1);
        assert_eq!(lens.selected_module(&graph), None); // expanded group
        lens.cycle_item(&graph, 1);
        assert_eq!(lens.selected_module(&graph), Some(a));
        assert_eq!(
            lens.rows(&graph, Side::Outgoing),
            vec![Row::Group("src/platform".into(), 1)]
        );
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        terminal
            .draw(|f| {
                lens.draw(
                    f,
                    Workspace::new(
                        f.area(),
                        false,
                        super::super::workspace::WorkspaceRole::Graph,
                    ),
                    &graph,
                    vec![],
                    0,
                )
            })
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(screen.contains("Imported by (2)"));
        assert!(screen.contains("Imports (1)"));
        assert!(screen.contains("contract"));
        assert!(screen.contains("features/workspace (2)"));
    }
    #[test]
    fn empty_graph_has_no_anchor() {
        assert_eq!(initial_anchor(&Graph::new("empty".into())), None);
    }
}
