//! Static evidence map for a single interface; does not imply runtime data flow.
use super::workspace::{Workspace, graph_columns};
use crate::{
    changes::ChangeLens,
    model::{Graph, Id, Kind},
};
use ratatui::{
    Frame,
    layout::{Alignment, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap},
};

pub(super) struct InterfaceLens {
    anchor: Id,
    focus: usize,
    selected: [usize; 2],
}

fn is_usage(graph: &Graph, id: Id) -> bool {
    graph.nodes()[id]
        .site_role
        .is_some_and(crate::model::SiteRole::is_usage)
}

pub(super) fn interface_for(graph: &Graph, id: Id) -> Option<Id> {
    match graph.nodes()[id].kind {
        Kind::Interface => Some(id),
        Kind::InterfaceSite => {
            let parent = graph.interface_parent(id);
            (graph.nodes()[parent].kind == Kind::Interface).then_some(parent)
        }
        _ => None,
    }
}

impl InterfaceLens {
    pub(super) fn new(graph: &Graph, id: Id) -> Option<Self> {
        let anchor = interface_for(graph, id)?;
        let mut lens = Self {
            anchor,
            focus: 1,
            selected: [0; 2],
        };
        if id != anchor {
            let side = if is_usage(graph, id) { 0 } else { 1 };
            lens.focus = side * 2;
            lens.selected[side] = lens
                .sites(graph, side)
                .iter()
                .position(|&s| s == id)
                .unwrap_or(0);
        }
        Some(lens)
    }
    pub(super) fn anchor(&self) -> Id {
        self.anchor
    }
    fn sites(&self, graph: &Graph, side: usize) -> Vec<Id> {
        graph
            .interface_children(self.anchor)
            .into_iter()
            .filter(|&id| {
                graph.nodes()[id].kind == Kind::InterfaceSite && is_usage(graph, id) == (side == 0)
            })
            .collect()
    }
    pub(super) fn selected(&self, graph: &Graph) -> Option<Id> {
        if self.focus == 1 {
            return Some(self.anchor);
        }
        let side = self.focus / 2;
        self.sites(graph, side).get(self.selected[side]).copied()
    }
    pub(super) fn move_horizontal(&mut self, delta: i32) {
        self.focus = (self.focus as i32 + delta).clamp(0, 2) as usize;
    }
    pub(super) fn cycle_item(&mut self, graph: &Graph, delta: i32) {
        let [left, right] = [self.sites(graph, 0).len(), self.sites(graph, 1).len()];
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
        if self.focus != 1 {
            let side = self.focus / 2;
            self.selected[side] = (self.selected[side] as i32)
                .saturating_add(delta)
                .clamp(0, self.sites(graph, side).len().saturating_sub(1) as i32)
                as usize;
        }
    }
    pub(super) fn change_label(&self, changes: Option<&ChangeLens>, id: Id) -> &'static str {
        match changes.and_then(|c| c.matches.get(&self.anchor)) {
            Some(ids) if ids.contains(&id) => "EDIT",
            Some(_) => "LINK",
            None => "",
        }
    }
    pub(super) fn draw(
        &self,
        frame: &mut Frame,
        workspace: Workspace,
        graph: &Graph,
        changes: Option<&ChangeLens>,
        preview: Vec<Line<'static>>,
        scroll: u16,
    ) {
        if let Some(area) = workspace.main {
            let columns = graph_columns(area, self.focus);

            for (side, col, title) in [(0, 0, "Usage sites"), (1, 4, "Other evidence")] {
                if columns[col].width == 0 || columns[col].height == 0 {
                    continue;
                }
                let sites = self.sites(graph, side);
                let items: Vec<_> = sites
                    .iter()
                    .map(|&id| {
                        let node = &graph.nodes()[id];
                        let label = self.change_label(changes, id);
                        let mut spans = Vec::new();
                        if !label.is_empty() {
                            spans.push(Span::styled(
                                format!("[{label}] "),
                                Style::default().fg(if label == "EDIT" {
                                    Color::Yellow
                                } else {
                                    Color::Cyan
                                }),
                            ));
                        }
                        spans.push(Span::raw(node.name.clone()));
                        ListItem::new(Line::from(spans))
                    })
                    .collect();
                let active = self.focus == side * 2;
                let state = &mut ListState::default();
                if active && !sites.is_empty() {
                    state.select(Some(self.selected[side]));
                }
                frame.render_stateful_widget(
                    List::new(items)
                        .block(panel(&format!("{title} ({})", sites.len()), active))
                        .highlight_style(Style::default().fg(Color::Black).bg(Color::Cyan))
                        .highlight_symbol("› "),
                    columns[col],
                    state,
                );
                if !sites.is_empty() {
                    let connector = columns[if side == 0 { 1 } else { 3 }];
                    if connector.height > 0 && connector.width > 0 {
                        frame.render_widget(
                            Paragraph::new("───").style(Style::default().fg(Color::Cyan)),
                            Rect::new(
                                connector.x,
                                connector.y + connector.height / 2,
                                connector.width,
                                1,
                            ),
                        );
                    }
                }
            }
            if columns[2].width > 0 && columns[2].height > 0 {
                let anchor = &graph.nodes()[self.anchor];
                let mut center = vec![Line::styled(
                    anchor.name.clone(),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )];
                if let Some(info) = &anchor.interface {
                    center.push(Line::raw(info.protocol.clone()));
                    center.push(Line::raw(info.confidence.clone()));
                }
                if let Some(ids) = changes.and_then(|c| c.matches.get(&self.anchor)) {
                    center.push(Line::styled(
                        format!("{} edited site(s)", ids.len()),
                        Style::default().fg(Color::Yellow),
                    ));
                }
                frame.render_widget(
                    Paragraph::new(center)
                        .alignment(Alignment::Center)
                        .wrap(Wrap { trim: true })
                        .block(panel("Interface", self.focus == 1)),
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
}
fn panel(title: &str, active: bool) -> Block<'_> {
    Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(if active { Color::Cyan } else { Color::Gray }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Location, Relation};
    #[test]
    fn separates_usage_from_other_evidence_and_preserves_exact_sites() {
        let mut graph = Graph::new("demo".into());
        let entry = graph.add(Kind::Interface, "channel".into(), String::new(), None);
        let other = graph.add(Kind::Interface, "other".into(), String::new(), None);
        let mut add = |parent, role: crate::model::SiteRole, path: &str, line| {
            let id = graph.add(
                Kind::InterfaceSite,
                role.label().into(),
                String::new(),
                Some(Location {
                    path: path.into(),
                    line,
                    end_line: line,
                }),
            );
            graph.set_site_role(id, role);
            graph.link(parent, id, Relation::Contains);
            id
        };
        let handler = add(entry, crate::model::SiteRole::Handler, "main.ts", 8);
        let usage = add(entry, crate::model::SiteRole::Caller, "preload.ts", 42);
        add(other, crate::model::SiteRole::Caller, "unrelated.ts", 5);
        let mut changes = ChangeLens::default();
        changes.matches.insert(entry, vec![handler]);
        let mut lens = InterfaceLens::new(&graph, handler).unwrap();
        assert_eq!(lens.selected(&graph), Some(handler));
        assert_eq!(lens.change_label(Some(&changes), handler), "EDIT");
        lens.move_horizontal(-1);
        assert_eq!(lens.selected(&graph), Some(entry));
        lens.move_horizontal(-1);
        assert_eq!(lens.selected(&graph), Some(usage));
        assert_eq!(lens.change_label(Some(&changes), usage), "LINK");
        assert_eq!(graph.nodes()[usage].location.as_ref().unwrap().line, 42);
        assert_eq!(lens.sites(&graph, 0), vec![usage]);
        lens.cycle_item(&graph, 1);
        assert_eq!(lens.selected(&graph), Some(entry));
        lens.cycle_item(&graph, 1);
        assert_eq!(lens.selected(&graph), Some(handler));
        lens.cycle_item(&graph, 1);
        assert_eq!(lens.selected(&graph), Some(usage));
        lens.cycle_item(&graph, -1);
        assert_eq!(lens.selected(&graph), Some(handler));

        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        t.draw(|f| {
            lens.draw(
                f,
                Workspace::new(
                    f.area(),
                    false,
                    super::super::workspace::WorkspaceRole::Graph,
                ),
                &graph,
                Some(&changes),
                vec![],
                0,
            )
        })
        .unwrap();
        let screen: String = t
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(screen.contains("[EDIT] handler"));
        assert!(screen.contains("[LINK] caller"));
        assert!(screen.contains("Usage sites (1)"));
    }
}
