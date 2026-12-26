mod graph_lens;
mod interface_lens;
mod product_map;
mod workspace;
use graph_lens::GraphLens;
use interface_lens::InterfaceLens;
use product_map::{MapDirection, ProductMap};
use workspace::Workspace;

use crate::{
    analyzer,
    changes::ChangeLens,
    highlight::PreviewCache,
    model::{Graph, Id, Kind, Relation},
};
use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{
    Frame, Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap},
};
use std::{
    cell::{Cell, RefCell},
    error::Error,
    fs,
    io::{self, Stdout},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Structure,
    Entrypoints,
    Interfaces,
    Changes,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Overview,
    DependsOn,
    UsedBy,
}
#[derive(Clone, Copy)]
enum Action {
    None,
    Quit,
    Editor(Id),
}

struct App {
    root: PathBuf,
    graph: Graph,
    elapsed: Duration,
    view: View,
    mode: Mode,
    left: usize,
    middle: usize,
    focus: usize,
    scroll: u16,
    scope: Id,
    detail_from_middle: bool,
    search: Option<String>,
    search_idx: usize,
    status: String,
    preview_cache: RefCell<PreviewCache>,
    changes: Option<Result<ChangeLens, String>>,
    graph_lens: Option<GraphLens>,
    interface_lens: Option<InterfaceLens>,
    product_map: ProductMap,
    flip_inspector: bool,
    map_tiles: RefCell<Vec<(Id, Rect)>>,
    inspector_only: Cell<bool>,
    lens_source: bool,
}
impl App {
    fn new(root: PathBuf, graph: Graph, elapsed: Duration) -> Self {
        let product_map = ProductMap::new(&graph, None);
        Self {
            root,
            graph,
            elapsed,
            view: View::Structure,
            mode: Mode::Overview,
            left: 0,
            middle: 0,
            focus: 0,
            scroll: 0,
            scope: 0,
            detail_from_middle: false,
            search: None,
            search_idx: 0,
            status: String::new(),
            preview_cache: RefCell::new(PreviewCache::default()),
            changes: None,
            graph_lens: None,
            interface_lens: None,
            product_map,
            flip_inspector: false,
            map_tiles: RefCell::new(Vec::new()),
            inspector_only: Cell::new(false),
            lens_source: false,
        }
    }
    fn left_nodes(&self) -> Vec<Id> {
        match self.view {
            View::Structure => self
                .product_map
                .sorted(&self.graph, self.graph.child_modules(self.scope)),
            View::Entrypoints => self.graph.entry_children(self.scope),
            View::Interfaces => self.graph.interface_children(self.scope),
            View::Changes => self
                .changes
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .map(|l| l.matches.keys().copied().collect())
                .unwrap_or_default(),
        }
    }
    fn left_id(&self) -> Option<Id> {
        self.left_nodes().get(self.left).copied()
    }
    fn middle_nodes(&self) -> Vec<Id> {
        let Some(id) = self.left_id() else {
            return Vec::new();
        };
        if self.view == View::Changes {
            return self
                .changes
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .and_then(|l| l.matches.get(&id))
                .cloned()
                .unwrap_or_default();
        }
        if self.view == View::Interfaces {
            return self.graph.interface_children(id);
        }
        if self.graph.nodes[id].kind == Kind::EntryGroup {
            return self.graph.entry_children(id);
        }
        let Some(module) = self.graph.module_for(id) else {
            return Vec::new();
        };
        match self.mode {
            Mode::DependsOn => self.graph.outgoing(module, Relation::Imports),
            Mode::UsedBy => self.graph.incoming(module, Relation::Imports),
            Mode::Overview => {
                let mut nodes = if self.view == View::Entrypoints {
                    self.graph.outgoing(id, Relation::Exposes)
                } else {
                    self.graph
                        .outgoing(module, Relation::Contains)
                        .into_iter()
                        .filter(|&i| {
                            matches!(self.graph.nodes[i].kind, Kind::Symbol | Kind::Module)
                        })
                        .collect()
                };
                if self.view == View::Entrypoints {
                    if !nodes.contains(&module) {
                        nodes.push(module);
                    }
                    for m in self.graph.reachable(module) {
                        if !nodes.contains(&m) {
                            nodes.push(m);
                        }
                    }
                } else {
                    nodes.extend(self.graph.outgoing(module, Relation::Imports));
                }
                nodes
            }
        }
    }
    fn selected(&self) -> Option<Id> {
        if self.focus == 0 || (self.focus == 2 && !self.detail_from_middle) {
            self.left_id()
        } else {
            self.middle_nodes()
                .get(self.middle)
                .copied()
                .or(self.left_id())
        }
    }
    fn reset_detail(&mut self) {
        self.middle = 0;
        self.scroll = 0;
        self.mode = Mode::Overview;
    }
    fn load_changes(&mut self) {
        if self.changes.is_none() {
            self.changes = Some(ChangeLens::load(&self.root, &self.graph));
            self.product_map = ProductMap::new(
                &self.graph,
                self.changes.as_ref().and_then(|r| r.as_ref().ok()),
            );
        }
    }
    fn switch(&mut self, view: View) {
        self.view = view;
        self.flip_inspector = false;
        self.lens_source = false;
        self.map_tiles.borrow_mut().clear();
        if matches!(view, View::Structure | View::Changes) {
            self.load_changes();
        }
        self.scope = 0;
        self.left = 0;
        self.focus = 0;
        self.detail_from_middle = false;
        self.reset_detail();
    }
    fn shift(index: &mut usize, len: usize, delta: i32) {
        if len == 0 {
            *index = 0;
        } else {
            *index = ((*index as i64) + (delta as i64)).clamp(0, (len - 1) as i64) as usize;
        }
    }
    fn jump(&mut self, id: Id) {
        let kind = self.graph.nodes[id].kind;
        if matches!(kind, Kind::Entrypoint | Kind::EntryGroup) {
            self.switch(View::Entrypoints);
            self.scope = self.graph.entry_parent(id);
            if let Some(i) = self.left_nodes().iter().position(|&n| n == id) {
                self.left = i;
            }
        } else if matches!(
            kind,
            Kind::InterfaceGroup | Kind::Interface | Kind::InterfaceSite
        ) {
            self.switch(View::Interfaces);
            let entry = if kind == Kind::InterfaceSite {
                self.graph.interface_parent(id)
            } else {
                id
            };
            self.scope = self.graph.interface_parent(entry);
            if let Some(i) = self.left_nodes().iter().position(|&n| n == entry) {
                self.left = i;
            }
            if kind == Kind::InterfaceSite {
                self.focus = 1;
                if let Some(i) = self.middle_nodes().iter().position(|&n| n == id) {
                    self.middle = i;
                }
            }
        } else if let Some(module) = self.graph.module_for(id) {
            self.switch(View::Structure);
            self.scope = self.graph.module_parent(module);
            if let Some(i) = self.left_nodes().iter().position(|&n| n == module) {
                self.left = i;
            }
            if kind == Kind::Symbol {
                self.focus = 1;
                if let Some(i) = self.middle_nodes().iter().position(|&n| n == id) {
                    self.middle = i;
                }
            }
        }
    }
    fn dive(&mut self) -> bool {
        if self.focus != 0 {
            return false;
        }
        let Some(id) = self.left_id() else {
            return false;
        };
        let children = match self.view {
            View::Structure => self.graph.child_modules(id),
            View::Entrypoints => self.graph.entry_children(id),
            View::Interfaces if self.graph.nodes[id].kind == Kind::InterfaceGroup => {
                self.graph.interface_children(id)
            }
            View::Interfaces | View::Changes => vec![],
        };
        if children.is_empty() {
            return false;
        }
        self.scope = id;
        self.left = 0;
        self.reset_detail();
        true
    }
    fn refresh(&mut self) {
        let current = self.selected().map(|i| {
            let n = &self.graph.nodes[i];
            (
                n.kind,
                n.name.clone(),
                (n.kind == Kind::EntryGroup).then(|| n.detail.clone()),
                n.location.as_ref().map(|l| (l.path.clone(), l.line)),
            )
        });
        let start = Instant::now();
        match analyzer::index(&self.root) {
            Ok(g) => {
                self.graph = g;
                self.changes = if matches!(self.view, View::Changes | View::Structure) {
                    Some(ChangeLens::load(&self.root, &self.graph))
                } else {
                    None
                };
                self.product_map = ProductMap::new(
                    &self.graph,
                    self.changes.as_ref().and_then(|r| r.as_ref().ok()),
                );
                self.preview_cache.borrow_mut().reset();
                self.elapsed = start.elapsed();
                self.scope = 0;
                self.left = 0;
                self.reset_detail();
                self.focus = 0;
                if let Some((kind, name, group_detail, loc)) = current
                    && let Some(n) = self.graph.nodes.iter().find(|n| {
                        n.kind == kind
                            && n.name == name
                            && group_detail.as_ref().is_none_or(|d| d == &n.detail)
                            && n.location.as_ref().map(|l| (l.path.clone(), l.line)) == loc
                    })
                {
                    if self.view == View::Changes {
                        let id = n.id;
                        let left = self.left_nodes();
                        if let Some(i) = left.iter().position(|&x| x == id) {
                            self.left = i;
                        } else if let Some((i, site)) =
                            left.iter().enumerate().find_map(|(i, &x)| {
                                self.changes
                                    .as_ref()?
                                    .as_ref()
                                    .ok()?
                                    .matches
                                    .get(&x)?
                                    .iter()
                                    .position(|&s| s == id)
                                    .map(|s| (i, s))
                            })
                        {
                            self.left = i;
                            self.focus = 1;
                            self.middle = site;
                        }
                    } else {
                        self.jump(n.id);
                    }
                }
                self.status = "Re-indexed from source (manual refresh)".into();
            }
            Err(e) => self.status = format!("Refresh failed: {e}"),
        }
    }
    fn move_map(&mut self, direction: MapDirection) {
        let ids = self.left_nodes();
        let Some(selected) = ids.get(self.left).copied() else {
            return;
        };
        let target = {
            let tiles = self.map_tiles.borrow();
            if tiles.iter().any(|(id, _)| *id == selected) {
                product_map::neighbor(&tiles, selected, direction)
            } else {
                // A rounded-away tile has no geometric position. Recover to
                // the closest visible item in size order; n/p reaches all.
                ids.iter()
                    .enumerate()
                    .filter(|(_, id)| tiles.iter().any(|(tile, _)| tile == *id))
                    .min_by_key(|(index, _)| index.abs_diff(self.left))
                    .map(|(_, id)| *id)
            }
        };
        if let Some(index) = target.and_then(|id| ids.iter().position(|&n| n == id)) {
            self.left = index;
            self.reset_detail();
        }
    }
    fn back(&mut self) {
        self.flip_inspector = false;
        match self.focus {
            2 => {
                self.focus = usize::from(self.detail_from_middle);
                self.scroll = 0;
            }
            1 => {
                self.focus = 0;
                self.reset_detail();
            }
            _ if self.scope != 0 => self.jump(self.scope),
            _ => {}
        }
    }
    fn move_pane(&mut self, right: bool) {
        if right {
            if self.focus == 0 && !self.middle_nodes().is_empty() {
                self.focus = 1;
            } else if self.focus == 1 {
                self.detail_from_middle = true;
                self.focus = 2;
            }
        } else if self.focus > 0 {
            self.focus = if self.focus == 2 && !self.detail_from_middle {
                0
            } else {
                self.focus - 1
            };
        }
        self.flip_inspector = false;
        self.scroll = 0;
    }
    fn enter_selection(&mut self) {
        self.flip_inspector = false;
        if self.focus == 2 || self.dive() || self.selected().is_none() {
            return;
        }
        if self.focus == 0 && !self.middle_nodes().is_empty() {
            self.focus = 1;
            self.scroll = 0;
            return;
        }
        if self.focus == 1
            && self.selected().is_some_and(|id| {
                matches!(
                    self.graph.nodes[id].kind,
                    Kind::Module
                        | Kind::EntryGroup
                        | Kind::Entrypoint
                        | Kind::InterfaceGroup
                        | Kind::Interface
                )
            })
        {
            self.jump(self.selected().unwrap());
            return;
        }
        self.detail_from_middle = self.focus == 1;
        self.focus = 2;
        self.scroll = 0;
    }
    fn key(&mut self, key: KeyEvent) -> Action {
        if key.kind != KeyEventKind::Press {
            return Action::None;
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Action::Quit;
        }
        self.status.clear();
        if self.search.is_none() {
            if let Some(view) = match key.code {
                KeyCode::Char('1') => Some(View::Structure),
                KeyCode::Char('2') => Some(View::Entrypoints),
                KeyCode::Char('3') => Some(View::Interfaces),
                KeyCode::Char('4') => Some(View::Changes),
                _ => None,
            } {
                self.graph_lens = None;
                self.interface_lens = None;
                self.switch(view);
                return Action::None;
            }
            if self.lens_source {
                match key.code {
                    KeyCode::Char('q') => return Action::Quit,
                    KeyCode::Esc | KeyCode::Backspace | KeyCode::Char('i' | 'g') => {
                        self.lens_source = false;
                        self.scroll = 0;
                    }
                    KeyCode::Char('j') | KeyCode::Down => {
                        self.scroll = self.scroll.saturating_add(1)
                    }
                    KeyCode::Char('k') | KeyCode::Up => self.scroll = self.scroll.saturating_sub(1),
                    KeyCode::PageDown => self.scroll = self.scroll.saturating_add(5),
                    KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(5),
                    KeyCode::Char('e') => {
                        if let Some(id) = self.preview_target() {
                            return Action::Editor(id);
                        }
                    }
                    KeyCode::Char('r') => {
                        self.lens_source = false;
                        self.graph_lens = None;
                        self.interface_lens = None;
                        self.refresh();
                    }
                    _ => {}
                }
                return Action::None;
            }
            if key.code == KeyCode::Char('i') {
                self.flip_inspector = !self.flip_inspector;
                return Action::None;
            }
            if key.code == KeyCode::Esc && self.inspector_only.get() {
                self.flip_inspector = false;
                return Action::None;
            }
        }
        if let Some(lens) = self.graph_lens.as_mut() {
            match key.code {
                KeyCode::Char('q') => return Action::Quit,
                KeyCode::Char('g') | KeyCode::Esc => {
                    self.graph_lens = None;
                    self.flip_inspector = false;
                }
                KeyCode::Char('r') => {
                    self.graph_lens = None;
                    self.interface_lens = None;
                    self.refresh();
                }
                KeyCode::Char('h') | KeyCode::Left => lens.move_horizontal(-1),
                KeyCode::Char('l') | KeyCode::Right => lens.move_horizontal(1),
                KeyCode::Char('j') | KeyCode::Down => lens.move_vertical(&self.graph, 1),
                KeyCode::Char('k') | KeyCode::Up => lens.move_vertical(&self.graph, -1),
                KeyCode::Enter => {
                    if lens.at_center() {
                        self.lens_source = true;
                    } else {
                        lens.enter(&self.graph);
                    }
                    self.flip_inspector = false;
                }
                KeyCode::Backspace => {
                    if !lens.back() {
                        self.graph_lens = None;
                    }
                    self.flip_inspector = false;
                }
                KeyCode::Char('e') => {
                    if let Some(id) = lens.selected_module(&self.graph) {
                        return Action::Editor(id);
                    }
                }
                KeyCode::PageDown => {
                    self.scroll = self.scroll.saturating_add(5);
                    return Action::None;
                }
                KeyCode::PageUp => {
                    self.scroll = self.scroll.saturating_sub(5);
                    return Action::None;
                }
                _ => {}
            }
            self.scroll = 0;
            return Action::None;
        }
        if let Some(lens) = self.interface_lens.as_mut() {
            match key.code {
                KeyCode::Char('q') => return Action::Quit,
                KeyCode::Char('g') | KeyCode::Esc | KeyCode::Backspace => {
                    self.interface_lens = None;
                    self.flip_inspector = false;
                }
                KeyCode::Char('r') => {
                    self.interface_lens = None;
                    self.refresh();
                }
                KeyCode::Char('h') | KeyCode::Left => lens.move_horizontal(-1),
                KeyCode::Char('l') | KeyCode::Right => lens.move_horizontal(1),
                KeyCode::Char('j') | KeyCode::Down => lens.move_vertical(&self.graph, 1),
                KeyCode::Char('k') | KeyCode::Up => lens.move_vertical(&self.graph, -1),
                KeyCode::Enter => {
                    if lens.selected(&self.graph).is_some() {
                        self.lens_source = true;
                        self.flip_inspector = false;
                    }
                }
                KeyCode::Char('e') => {
                    if let Some(id) = lens.selected(&self.graph)
                        && self.graph.nodes[id].kind == Kind::InterfaceSite
                    {
                        return Action::Editor(id);
                    }
                }
                KeyCode::Char('m') => {
                    if let Some(module) = lens
                        .selected(&self.graph)
                        .and_then(|id| self.graph.module_for(id))
                    {
                        self.graph_lens = Some(GraphLens::new(module));
                    }
                }
                KeyCode::PageDown => {
                    self.scroll = self.scroll.saturating_add(5);
                    return Action::None;
                }
                KeyCode::PageUp => {
                    self.scroll = self.scroll.saturating_sub(5);
                    return Action::None;
                }
                _ => {}
            }
            self.scroll = 0;
            return Action::None;
        }
        if let Some(query) = self.search.as_mut() {
            match key.code {
                KeyCode::Esc => {
                    self.search = None;
                }
                KeyCode::Enter => {
                    let hits = self.graph.search(query);
                    if let Some(&id) = hits.get(self.search_idx) {
                        self.jump(id);
                    }
                    self.search = None;
                }
                KeyCode::Down => {
                    Self::shift(&mut self.search_idx, self.graph.search(query).len(), 1)
                }
                KeyCode::Up => {
                    Self::shift(&mut self.search_idx, self.graph.search(query).len(), -1)
                }
                KeyCode::Backspace => {
                    query.pop();
                    self.search_idx = 0;
                }
                KeyCode::Char(c) => {
                    query.push(c);
                    self.search_idx = 0;
                }
                _ => {}
            }
            return Action::None;
        }
        if self.at_product_overview() {
            if let Some(direction) = match key.code {
                KeyCode::Char('h') | KeyCode::Left => Some(MapDirection::Left),
                KeyCode::Char('l') | KeyCode::Right => Some(MapDirection::Right),
                KeyCode::Char('k') | KeyCode::Up => Some(MapDirection::Up),
                KeyCode::Char('j') | KeyCode::Down => Some(MapDirection::Down),
                _ => None,
            } {
                self.move_map(direction);
                return Action::None;
            }
            if matches!(key.code, KeyCode::Char('n' | 'p')) {
                let len = self.left_nodes().len();
                Self::shift(
                    &mut self.left,
                    len,
                    if key.code == KeyCode::Char('n') {
                        1
                    } else {
                        -1
                    },
                );
                self.reset_detail();
                return Action::None;
            }
        }
        match key.code {
            KeyCode::Char('q') => return Action::Quit,
            KeyCode::Backspace => self.back(),
            KeyCode::Esc => {
                if self.focus != 0 {
                    self.back();
                }
            }
            KeyCode::Tab => self.switch(match self.view {
                View::Structure => View::Entrypoints,
                View::Entrypoints => View::Interfaces,
                View::Interfaces => View::Changes,
                View::Changes => View::Structure,
            }),
            KeyCode::Char('/') => {
                self.search = Some(String::new());
                self.search_idx = 0;
            }
            KeyCode::Char('j') | KeyCode::Down => match self.focus {
                0 => {
                    let len = self.left_nodes().len();
                    Self::shift(&mut self.left, len, 1);
                    self.reset_detail();
                }
                1 => {
                    let len = self.middle_nodes().len();
                    Self::shift(&mut self.middle, len, 1);
                    self.scroll = 0;
                }
                _ => self.scroll = self.scroll.saturating_add(1),
            },
            KeyCode::Char('k') | KeyCode::Up => match self.focus {
                0 => {
                    let len = self.left_nodes().len();
                    Self::shift(&mut self.left, len, -1);
                    self.reset_detail();
                }
                1 => {
                    let len = self.middle_nodes().len();
                    Self::shift(&mut self.middle, len, -1);
                    self.scroll = 0;
                }
                _ => self.scroll = self.scroll.saturating_sub(1),
            },
            KeyCode::Char('h') | KeyCode::Left => self.move_pane(false),
            KeyCode::Char('l') | KeyCode::Right => self.move_pane(true),
            KeyCode::Char('g') => {
                self.flip_inspector = false;
                if let Some(lens) = self
                    .selected()
                    .and_then(|id| InterfaceLens::new(&self.graph, id))
                {
                    self.interface_lens = Some(lens);
                    self.scroll = 0;
                } else if let Some(module) =
                    self.selected().and_then(|id| self.graph.module_for(id))
                {
                    self.graph_lens = Some(GraphLens::new(module));
                    self.scroll = 0;
                } else {
                    self.status = "Select a source module first".into();
                }
            }
            KeyCode::Char('d') | KeyCode::Char('u') => {
                let Some(module) = self.selected().and_then(|id| self.graph.module_for(id)) else {
                    self.status = "Select a source entry or module first".into();
                    return Action::None;
                };
                self.jump(module);
                self.mode = if key.code == KeyCode::Char('d') {
                    Mode::DependsOn
                } else {
                    Mode::UsedBy
                };
                self.middle = 0;
                self.focus = 1;
                self.scroll = 0;
            }
            KeyCode::Char('b') => {
                self.mode = Mode::Overview;
                self.middle = 0;
                self.scroll = 0;
            }
            KeyCode::Enter => self.enter_selection(),
            KeyCode::Char('e') => {
                if let Some(id) = self.preview_target() {
                    return Action::Editor(id);
                }
            }
            KeyCode::Char('r') => self.refresh(),
            _ => {}
        }
        Action::None
    }
    fn preview_target(&self) -> Option<Id> {
        if let Some(lens) = &self.graph_lens {
            return lens.selected_module(&self.graph);
        }
        if let Some(lens) = &self.interface_lens {
            return lens.selected(&self.graph);
        }
        let id = self.selected()?;
        if self.view == View::Changes && self.graph.nodes[id].kind == Kind::Interface {
            return self
                .changes
                .as_ref()?
                .as_ref()
                .ok()?
                .matches
                .get(&id)?
                .first()
                .copied();
        }
        Some(id)
    }
    fn preview(&self) -> Vec<Line<'static>> {
        let Some(id) = self.preview_target() else {
            if let Some(lens) = &self.graph_lens {
                return vec![Line::raw(
                    lens.group_detail(&self.graph)
                        .unwrap_or_else(|| "No dependency in this direction".into()),
                )];
            }
            if self.interface_lens.is_some() {
                return vec![Line::raw("No static evidence on this side.")];
            }
            if self.view == View::Changes {
                return vec![
                    Line::from(self.change_summary()),
                    Line::from(
                        "Current-side line overlap only. Removed interfaces and indirect impacts are not detected.",
                    ),
                    Line::from("Press r to refresh; 3 for all interfaces."),
                ];
            }
            return vec![Line::from("No matching source modules.")];
        };
        let node = &self.graph.nodes[id];
        let map_preview = self.interface_lens.is_some() && self.graph_lens.is_none();
        let mut lines = vec![
            Line::styled(
                node.name.clone(),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Line::from(format!("{:?} · {}", node.kind, node.detail)),
            Line::from(""),
        ];
        if let Some(lens) = self
            .interface_lens
            .as_ref()
            .filter(|_| self.graph_lens.is_none())
        {
            if id == lens.anchor() {
                lines.push(Line::raw(
                    "Static interface evidence, not runtime reachability.",
                ));
                lines.push(Line::raw("h/l to select a source site. EDIT = hunk overlap; LINK = same interface, no overlap established."));
                return lines;
            }
            let label = lens.change_label(self.active_changes(), id);
            lines.truncate(1);
            if let Some(loc) = &node.location {
                lines.push(Line::raw(format!(
                    "{}:{}–{}",
                    loc.path, loc.line, loc.end_line
                )));
            }
            if label == "EDIT" {
                lines.push(Line::raw("EDIT: current-side Git hunk overlaps this site."));
            } else if label == "LINK" {
                lines.push(Line::raw(
                    "LINK: related static evidence; changed-line overlap not established.",
                ));
            } else {
                lines.push(Line::raw(
                    "Static interface evidence; runtime use not verified.",
                ));
            }
        } else if self.view == View::Changes && self.graph_lens.is_none() {
            if let Some(entry) = self.left_id() {
                lines.push(Line::from(format!(
                    "Interface: {}",
                    self.graph.nodes[entry].name
                )));
            }
            lines.push(Line::from(
                "Current-side changed-line evidence (not proof of API or runtime change).",
            ));
        }
        if !node.evidence.is_empty() {
            lines.push(Line::from("Configuration evidence:"));
            for e in &node.evidence {
                let position = e.line.map(|n| format!(":{}", n)).unwrap_or_default();
                lines.push(Line::from(format!(
                    "{}{} · {} = {}",
                    e.path, position, e.field, e.value
                )));
                if !fs::read_to_string(self.root.join(&e.path))
                    .is_ok_and(|src| self.graph.source_is_current(&e.path, &src))
                {
                    lines.push(Line::from("Configuration changed; press r to refresh."));
                }
            }
            lines.push(Line::from(""));
        }
        if !map_preview && let Some(module) = self.graph.module_for(id) {
            lines.push(Line::from(format!(
                "Module imports: {} · imported by: {}",
                self.graph.outgoing(module, Relation::Imports).len(),
                self.graph.incoming(module, Relation::Imports).len()
            )));
        }
        if let Some(loc) = &node.location {
            let ranges = if self.view == View::Changes && self.graph_lens.is_none() {
                self.changes
                    .as_ref()
                    .and_then(|r| r.as_ref().ok())
                    .map(|l| l.ranges_for(loc))
                    .unwrap_or_default()
            } else {
                vec![]
            };
            if !ranges.is_empty() {
                lines.push(Line::from(format!(
                    "Edited lines: {}",
                    ranges
                        .iter()
                        .take(8)
                        .map(|(a, b)| if a == b {
                            a.to_string()
                        } else {
                            format!("{a}–{b}")
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
                if ranges.len() > 8 {
                    lines.push(Line::from(format!("+{} more ranges", ranges.len() - 8)));
                }
            }
            if !map_preview {
                lines.push(Line::from(format!(
                    "{}:{}–{}",
                    loc.path, loc.line, loc.end_line
                )));
                lines.push(Line::from(""));
            }
            match fs::read_to_string(self.root.join(&loc.path)) {
                Ok(src) if self.graph.source_is_current(&loc.path, &src) => {
                    let revision = self.graph.source_revisions[&loc.path];
                    lines.extend(self.preview_cache.borrow_mut().render(
                        &loc.path,
                        revision,
                        &src,
                        ranges.first().map_or(loc.line, |r| r.0),
                        ranges.first().map_or(loc.end_line, |r| r.1),
                    ));
                }
                Ok(_) => lines.push(Line::from(
                    "Source changed since indexing. Press r to refresh.",
                )),
                Err(e) => lines.push(Line::from(format!("Unable to preview: {e}"))),
            }
        }
        lines
    }
    fn active_changes(&self) -> Option<&ChangeLens> {
        if self.view != View::Changes {
            return None;
        }
        self.changes.as_ref()?.as_ref().ok()
    }
    fn change_summary(&self) -> String {
        match &self.changes {
            Some(Ok(l)) => format!(
                "HEAD→worktree · {} files · {} IF matches · {} unindexed · {} stale · {} no-current",
                l.files,
                l.matches.len(),
                l.unindexed,
                l.stale,
                l.without_current_lines
            ),
            Some(Err(e)) => format!("Git change lens unavailable: {e}"),
            None => "Git change lens not loaded".into(),
        }
    }
    // The root structure selection is the product overview, not an arbitrary
    // first module's source. Enter/right still follows the ordinary hierarchy.
    fn at_product_overview(&self) -> bool {
        self.view == View::Structure && self.focus == 0 && self.mode == Mode::Overview
    }
    fn product_overview(&self) -> Vec<Line<'static>> {
        let section = |title: &str| {
            Line::styled(
                title.to_owned(),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            )
        };
        let mut lines = vec![section("Selected module")];
        if let Some(id) = self.left_id() {
            let metric = self.product_map.metric(id);
            let total = self.product_map.metric(self.scope).lines;
            let share = metric.lines as f64 / total.max(1) as f64 * 100.0;
            lines.push(Line::raw(self.graph.nodes[id].name.clone()));
            lines.push(Line::raw(format!(
                "{} lines · {} files",
                metric.lines, metric.files
            )));
            lines.push(Line::raw(format!("{share:.1}% of parent")));
            lines.push(Line::raw(match metric.changed {
                Some(n) => format!(
                    "{n} edited ({:.1}%)",
                    n as f64 / metric.lines.max(1) as f64 * 100.0
                ),
                None => "Edit ratio unavailable".into(),
            }));
        }
        lines.push(Line::raw(""));
        lines.push(section("Current-side edit %"));
        lines.push(product_map::legend());
        if let Some(Ok(c)) = &self.changes
            && c.unindexed + c.stale + c.without_current_lines > 0
        {
            lines.push(Line::raw(format!(
                "{} unindexed · {} stale · {} no-current",
                c.unindexed, c.stale, c.without_current_lines
            )));
        }
        let mut launch_count = 0;
        let mut pending: Vec<_> = self
            .graph
            .entry_children(0)
            .into_iter()
            .filter(|&id| self.graph.nodes[id].name == crate::model::LAUNCH_GROUP_LABEL)
            .collect();
        while let Some(id) = pending.pop() {
            if self.graph.nodes[id].kind == Kind::Entrypoint {
                launch_count += 1;
            } else {
                pending.extend(self.graph.entry_children(id));
            }
        }
        lines.push(Line::raw(""));
        lines.push(section("Product boundaries"));
        lines.push(Line::raw(format!("{launch_count} launch candidates")));
        for id in self.graph.interface_children(0) {
            lines.push(Line::raw(format!(
                "{}  {}",
                self.graph.nodes[id].name,
                self.graph.interface_children(id).len()
            )));
        }
        lines.push(Line::raw(""));
        lines.push(Line::raw("Area = indexed lines"));
        lines
    }
    fn draw_search(&self, frame: &mut Frame, bounds: Rect) {
        if let Some(query) = &self.search {
            let width = (bounds.width * 4 / 5).max(1);
            let height = (bounds.height * 3 / 4).max(1);
            let area = Rect::new(
                bounds.x + (bounds.width - width) / 2,
                bounds.y + (bounds.height - height) / 2,
                width,
                height,
            );
            frame.render_widget(ratatui::widgets::Clear, area);
            self.list(
                frame,
                area,
                &format!("/ {query} · Enter jump · Esc close"),
                self.graph.search(query),
                self.search_idx,
                true,
            );
        }
    }
    fn breadcrumb(&self) -> String {
        let mut path = Vec::new();
        let mut scope = self.scope;
        while scope != 0 && path.len() < 64 {
            path.push(self.graph.nodes[scope].name.clone());
            scope = match self.view {
                View::Structure => self.graph.module_parent(scope),
                View::Entrypoints => self.graph.entry_parent(scope),
                View::Interfaces => self.graph.interface_parent(scope),
                View::Changes => 0,
            };
        }
        path.reverse();
        path.insert(0, self.graph.nodes[0].name.clone());
        if self.focus > 0
            && let Some(id) = self.left_id()
        {
            path.push(self.graph.nodes[id].name.clone());
        }
        if self.focus == 2
            && self.detail_from_middle
            && let Some(id) = self.selected()
        {
            path.push(self.graph.nodes[id].name.clone());
        }
        format!("cande / {}", path.join(" / "))
    }
    fn draw(&self, frame: &mut Frame) {
        let bounds = frame.area();
        let sections = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),
                Constraint::Min(1),
                Constraint::Length(3),
            ])
            .split(bounds);
        let in_graph = self.graph_lens.is_some() || self.interface_lens.is_some();
        let focus_label = if self.lens_source {
            "Source evidence"
        } else if self.graph_lens.is_some() {
            "Static imports · one hop"
        } else if self.interface_lens.is_some() {
            "Static IF evidence · EDIT=overlap · LINK=related"
        } else if self.at_product_overview() {
            "Treemap · area=lines · color=edits"
        } else if self.focus == 2 {
            "Source evidence"
        } else if self.focus == 1 {
            "Explore selection"
        } else {
            "Explore"
        };
        let tabs = [
            (View::Structure, "1 Map"),
            (View::Entrypoints, "2 Entry"),
            (View::Interfaces, "3 IF"),
            (View::Changes, "4 Changes"),
        ];
        let mut nav = Vec::new();
        for (view, label) in tabs {
            let active = self.view == view;
            nav.push(Span::styled(
                format!(" {label} "),
                if active {
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Cyan)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::Gray)
                },
            ));
            nav.push(Span::raw(" "));
        }
        let summary = if !self.status.is_empty() {
            self.status.clone()
        } else if self.view == View::Changes && !in_graph {
            self.change_summary()
        } else if self.at_product_overview() {
            let name = self
                .left_id()
                .map_or("—", |id| self.graph.nodes[id].name.as_str());
            format!(
                "{name} selected · {} total lines · area=lines · color=edits · {:.0?}",
                self.product_map.metric(self.scope).lines,
                self.elapsed
            )
        } else {
            format!(
                "{focus_label} · {} warnings · {:.0?}",
                self.graph.warnings.len(),
                self.elapsed
            )
        };
        frame.render_widget(
            Paragraph::new(vec![
                Line::styled(
                    self.breadcrumb(),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Line::from(nav),
                Line::styled(summary, Style::default().fg(Color::Gray)),
            ]),
            sections[0],
        );

        let body = sections[1];
        let workspace = Workspace::new(body, self.flip_inspector, in_graph);
        self.inspector_only
            .set(workspace.main.is_none() && self.focus != 2 && !self.lens_source);
        let inspector_hint = match (workspace.main, workspace.inspector) {
            (None, Some(_)) => "i canvas",
            (Some(_), Some(_)) => "i hide details",
            _ => "i details",
        };
        let footer = if self.lens_source && in_graph {
            self.draw_preview(frame, body, true);
            "j/k scroll · Backspace/Esc back · e editor · r refresh · q quit".into()
        } else if let Some(lens) = &self.graph_lens {
            lens.draw(frame, workspace, &self.graph, self.preview(), self.scroll);
            format!(
                "hjkl/arrows move · Enter open · Backspace back · {inspector_hint} · PgUp/Dn source · q quit"
            )
        } else if let Some(lens) = &self.interface_lens {
            lens.draw(
                frame,
                workspace,
                &self.graph,
                self.active_changes(),
                self.preview(),
                self.scroll,
            );
            format!(
                "hjkl/arrows move · Enter source · Backspace back · {inspector_hint} · m imports · e editor · q quit"
            )
        } else if self.at_product_overview() {
            let ids = self.left_nodes();
            // Use the actual canvas geometry, or the canvas that will return
            // when the compact inspector is closed.
            let area = workspace.main.unwrap_or(body);
            *self.map_tiles.borrow_mut() = self.product_map.visible_tiles(area, &ids);
            if let Some(area) = workspace.main {
                self.product_map.draw(
                    frame,
                    area,
                    &self.graph,
                    &ids,
                    self.left_id(),
                    if self.scope == 0 {
                        "Product map"
                    } else {
                        "Module map"
                    },
                );
            }
            if let Some(area) = workspace.inspector {
                frame.render_widget(
                    Paragraph::new(self.product_overview())
                        .block(border("Map details", workspace.main.is_none()))
                        .wrap(Wrap { trim: false }),
                    area,
                );
            }
            format!(
                "hjkl/arrows move · Enter open · Backspace back · n/p all · {inspector_hint} · / search · g graph · q quit"
            )
        } else if self.focus == 2 {
            self.draw_preview(frame, body, true);
            "j/k scroll · Backspace/Esc back · e editor · / search · g graph · r refresh · q quit"
                .into()
        } else {
            let left_title = match self.view {
                View::Changes => "Changed interfaces",
                View::Interfaces if self.scope == 0 => "Interface protocols",
                View::Entrypoints if self.scope == 0 => "Entry categories",
                View::Structure if self.scope == 0 => "Modules",
                _ => self.graph.nodes[self.scope].name.as_str(),
            };
            let related_title = match self.mode {
                Mode::DependsOn => "Depends on",
                Mode::UsedBy => "Used by",
                Mode::Overview => match self.view {
                    View::Entrypoints => "Entries & imports",
                    View::Changes => "Changed evidence",
                    View::Interfaces => "Interface evidence",
                    View::Structure => "Symbols & imports",
                },
            };
            if self.focus == 0 {
                if let Some(area) = workspace.main {
                    self.list(frame, area, left_title, self.left_nodes(), self.left, true);
                }
                if let Some(area) = workspace.inspector {
                    self.list(
                        frame,
                        area,
                        related_title,
                        self.middle_nodes(),
                        self.middle,
                        false,
                    );
                }
            } else {
                if let Some(area) = workspace.main {
                    self.list(
                        frame,
                        area,
                        related_title,
                        self.middle_nodes(),
                        self.middle,
                        true,
                    );
                }
                if let Some(area) = workspace.inspector {
                    self.draw_preview(frame, area, false);
                }
            }
            format!(
                "hjkl/arrows move · Enter open · Backspace back · {inspector_hint} · / search · g graph · d/u deps · q quit"
            )
        };
        frame.render_widget(
            Paragraph::new(footer)
                .block(Block::default().borders(Borders::TOP))
                .wrap(Wrap { trim: true }),
            sections[2],
        );
        self.draw_search(frame, bounds);
    }
    fn draw_preview(&self, frame: &mut Frame, area: Rect, active: bool) {
        frame.render_widget(
            Paragraph::new(self.preview())
                .block(border("Source preview", active))
                .wrap(Wrap { trim: false })
                .scroll((self.scroll, 0)),
            area,
        );
    }
    fn list(
        &self,
        frame: &mut Frame,
        area: Rect,
        title: &str,
        ids: Vec<Id>,
        selected: usize,
        active: bool,
    ) {
        let items: Vec<_> = ids
            .iter()
            .map(|&i| {
                let node = &self.graph.nodes[i];
                let tag = match node.kind {
                    Kind::Module => "mod",
                    Kind::Symbol => "sym",
                    Kind::Entrypoint => "api",
                    Kind::EntryGroup | Kind::InterfaceGroup => "grp",
                    Kind::Interface => "if",
                    Kind::InterfaceSite => "src",
                    _ => "file",
                };
                ListItem::new(Line::from(vec![
                    Span::styled(format!("{tag} "), Style::default().fg(Color::DarkGray)),
                    Span::raw(if self.search.is_some() && node.kind == Kind::Symbol {
                        format!(
                            "{} · {}",
                            node.name,
                            node.location
                                .as_ref()
                                .map(|l| l.path.as_str())
                                .unwrap_or("")
                        )
                    } else if node.kind == Kind::InterfaceGroup {
                        format!("{} ({})", node.name, self.graph.interface_children(i).len())
                    } else if node.kind == Kind::EntryGroup {
                        let label = if self.graph.entry_parent(i) == 0 {
                            node.name.as_str()
                        } else {
                            Path::new(&node.name)
                                .file_name()
                                .and_then(|p| p.to_str())
                                .unwrap_or(&node.name)
                        };
                        format!("{label} ({})", self.graph.entry_children(i).len())
                    } else {
                        node.name.clone()
                    }),
                ]))
            })
            .collect();
        let list = List::new(items)
            .block(border(title, active))
            .highlight_style(Style::default().fg(Color::Black).bg(if active {
                Color::Cyan
            } else {
                Color::Gray
            }))
            .highlight_symbol("› ");
        let mut state = ListState::default();
        if !ids.is_empty() {
            state.select(Some(selected.min(ids.len() - 1)));
        }
        frame.render_stateful_widget(list, area, &mut state);
    }
}
fn border(title: &str, active: bool) -> Block<'_> {
    Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(if active { Color::Cyan } else { Color::DarkGray }))
}
type Screen = Terminal<CrosstermBackend<Stdout>>;
fn enter() -> io::Result<Screen> {
    enable_raw_mode()?;
    let mut out = io::stdout();
    if let Err(e) = execute!(out, EnterAlternateScreen) {
        let _ = disable_raw_mode();
        return Err(e);
    }
    match Terminal::new(CrosstermBackend::new(out)) {
        Ok(t) => Ok(t),
        Err(e) => {
            let _ = disable_raw_mode();
            let _ = execute!(io::stdout(), LeaveAlternateScreen);
            Err(e)
        }
    }
}
fn leave(t: &mut Screen) {
    let _ = disable_raw_mode();
    let _ = execute!(t.backend_mut(), LeaveAlternateScreen);
    let _ = t.show_cursor();
}
fn open_editor(root: &Path, graph: &Graph, id: Id) -> Result<(), Box<dyn Error>> {
    for e in &graph.nodes[id].evidence {
        if !graph.source_is_current(&e.path, &fs::read_to_string(root.join(&e.path))?) {
            return Err("Configuration changed; press r before opening an editor".into());
        }
    }
    let Some(loc) = &graph.nodes[id].location else {
        return Err("No source location".into());
    };
    let editor = std::env::var("EDITOR")
        .or_else(|_| std::env::var("VISUAL"))
        .unwrap_or("vi".into());
    let mut parts = editor.split_whitespace();
    let exe = parts.next().ok_or("Empty EDITOR")?;
    let mut command = Command::new(exe);
    command.args(parts);
    let file = root.join(&loc.path);
    if !graph.source_is_current(&loc.path, &fs::read_to_string(&file)?) {
        return Err("Source changed since indexing; press r before opening an editor".into());
    }
    if Path::new(exe)
        .file_name()
        .is_some_and(|s| s == "code" || s == "codium")
    {
        command
            .arg("--goto")
            .arg(format!("{}:{}", file.display(), loc.line));
    } else {
        command.arg(format!("+{}", loc.line)).arg(file);
    }
    let status = command.status()?;
    if !status.success() {
        return Err(format!("Editor exited with {status}").into());
    }
    Ok(())
}
pub fn run(
    root: PathBuf,
    graph: Graph,
    elapsed: Duration,
    entries: bool,
    interfaces: bool,
    changes: bool,
    local_graph: bool,
) -> Result<(), Box<dyn Error>> {
    let mut app = App::new(root, graph, elapsed);
    if local_graph {
        if let Some(id) = graph_lens::initial_anchor(&app.graph) {
            app.jump(id);
            app.graph_lens = Some(GraphLens::new(id));
        }
    } else if changes {
        app.switch(View::Changes);
    } else if interfaces {
        app.switch(View::Interfaces);
    } else if entries {
        app.switch(View::Entrypoints);
    } else {
        app.load_changes();
    }
    let mut term = enter()?;
    let result = (|| -> Result<(), Box<dyn Error>> {
        loop {
            term.draw(|f| app.draw(f))?;
            if let Event::Key(k) = event::read()? {
                match app.key(k) {
                    Action::Quit => return Ok(()),
                    Action::Editor(id) => {
                        leave(&mut term);
                        if let Err(e) = open_editor(&app.root, &app.graph, id) {
                            app.status = e.to_string();
                        }
                        term = enter()?;
                    }
                    Action::None => {}
                }
            }
        }
    })();
    leave(&mut term);
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grouped_entry_navigation() {
        let mut g = Graph::new("demo".into());
        let module = g.add(Kind::Module, "source".into(), String::new(), None);
        let symbol = g.add(Kind::Symbol, "run".into(), String::new(), None);
        let group = g.add(Kind::EntryGroup, "Callable".into(), String::new(), None);
        let folder = g.add(Kind::EntryGroup, "source.rs".into(), String::new(), None);
        let entry = g.add(Kind::Entrypoint, "run".into(), String::new(), None);
        g.link(0, group, Relation::Contains);
        g.link(group, folder, Relation::Contains);
        g.link(folder, entry, Relation::Contains);
        g.link(0, module, Relation::Contains);
        g.link(module, symbol, Relation::Contains);
        g.link(entry, symbol, Relation::Exposes);
        let mut a = App::new(PathBuf::from("."), g, Duration::ZERO);
        a.switch(View::Entrypoints);
        assert_eq!(a.left_nodes(), vec![group]);
        assert_eq!(a.middle_nodes(), vec![folder]);
        assert!(a.dive());
        assert_eq!(a.left_nodes(), vec![folder]);
        assert!(a.dive());
        assert_eq!(a.left_nodes(), vec![entry]);
        assert_eq!(a.middle_nodes(), vec![symbol, module]);
        a.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(a.left_id(), Some(folder));
        a.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(a.left_id(), Some(group));
        a.jump(entry);
        assert_eq!(a.left_id(), Some(entry));
        let mut t = Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        t.draw(|f| a.draw(f)).unwrap();
    }
    #[test]
    fn interface_navigation_render() {
        let mut g = Graph::new("demo".into());
        let group = g.add(
            Kind::InterfaceGroup,
            "MCP tools".into(),
            String::new(),
            None,
        );
        let ep = g.add(
            Kind::Interface,
            "read".into(),
            "Input: PageArgs".into(),
            None,
        );
        let site = g.add(Kind::InterfaceSite, "handler".into(), String::new(), None);
        g.link(0, group, Relation::Contains);
        g.link(group, ep, Relation::Contains);
        g.link(ep, site, Relation::Contains);
        let mut a = App::new(PathBuf::from("."), g, Duration::ZERO);
        a.key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::NONE));
        assert_eq!(a.left_nodes(), vec![group]);
        assert!(a.dive());
        assert_eq!(a.left_id(), Some(ep));
        assert_eq!(a.middle_nodes(), vec![site]);
        a.jump(site);
        assert_eq!(a.selected(), Some(site));
        let mut t = Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        t.draw(|f| a.draw(f)).unwrap();
    }
    #[test]
    fn change_interface_map_navigates_to_related_site_and_imports() {
        let mut g = Graph::new("demo".into());
        let ep = g.add(Kind::Interface, "channel".into(), String::new(), None);
        let handler = g.add(Kind::InterfaceSite, "handler".into(), String::new(), None);
        let caller = g.add(
            Kind::InterfaceSite,
            "caller".into(),
            String::new(),
            Some(crate::model::Location {
                path: "preload.ts".into(),
                line: 42,
                end_line: 42,
            }),
        );
        g.nodes[handler].site_role = Some("handler".into());
        g.nodes[caller].site_role = Some("caller".into());
        g.link(ep, handler, Relation::Contains);
        g.link(ep, caller, Relation::Contains);
        let module = g.add(Kind::Module, "preload".into(), String::new(), None);
        g.link(caller, module, Relation::DefinedIn);
        let mut a = App::new(PathBuf::from("."), g, Duration::ZERO);
        let mut changes = ChangeLens::default();
        changes.matches.insert(ep, vec![handler]);
        a.changes = Some(Ok(changes));
        a.switch(View::Changes);
        let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        a.key(key('g'));
        assert_eq!(a.preview_target(), Some(ep));
        a.key(key('h'));
        assert_eq!(a.preview_target(), Some(caller));
        assert!(matches!(a.key(key('e')), Action::Editor(id) if id == caller));
        a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(a.lens_source);
        assert_eq!(a.preview_target(), Some(caller));
        a.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert!(!a.lens_source);
        assert_eq!(a.preview_target(), Some(caller));
        a.key(key('m'));
        assert_eq!(a.preview_target(), Some(module));
        a.key(key('g'));
        assert_eq!(a.preview_target(), Some(caller));
        a.key(key('g'));
        assert_eq!(a.preview_target(), Some(handler));
    }
    #[test]
    fn overview_first_and_progressive_disclosure() {
        let mut g = Graph::new("demo".into());
        let module = g.add(Kind::Module, "primary".into(), String::new(), None);
        let symbol = g.add(
            Kind::Symbol,
            "implementation_detail".into(),
            String::new(),
            None,
        );
        g.link(0, module, Relation::Contains);
        g.link(module, symbol, Relation::Contains);
        let launch = g.add(
            Kind::EntryGroup,
            crate::model::LAUNCH_GROUP_LABEL.into(),
            String::new(),
            None,
        );
        let folder = g.add(Kind::EntryGroup, "main.ts".into(), String::new(), None);
        let entry = g.add(Kind::Entrypoint, "run".into(), String::new(), None);
        g.link(0, launch, Relation::Contains);
        g.link(launch, folder, Relation::Contains);
        g.link(folder, entry, Relation::Contains);
        let group = g.add(
            Kind::InterfaceGroup,
            "MCP tools".into(),
            String::new(),
            None,
        );
        let interface = g.add(Kind::Interface, "read".into(), String::new(), None);
        g.link(0, group, Relation::Contains);
        g.link(group, interface, Relation::Contains);
        let mut a = App::new(PathBuf::from("."), g, Duration::ZERO);
        let mut t = Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        let render = |t: &mut Terminal<ratatui::backend::TestBackend>, a: &App| {
            t.draw(|f| a.draw(f)).unwrap();
            t.backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect::<String>()
        };
        let screen = render(&mut t, &a);
        assert!(screen.contains("Product map"));
        assert!(screen.contains("1 launch candidates"));
        assert!(screen.contains("MCP tools  1"));
        assert!(!screen.contains("implementation_detail"));
        let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!a.at_product_overview());
        assert_eq!(a.selected(), Some(symbol));
        let screen = render(&mut t, &a);
        assert!(screen.contains("implementation_detail"));
        a.key(key('1'));
        assert!(a.at_product_overview());
        a.key(key('/'));
        assert!(render(&mut t, &a).contains("Enter jump"));
        a.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(a.at_product_overview());
    }
    #[test]
    fn compact_inspector_and_progressive_source() {
        let mut graph = Graph::new("demo".into());
        let folder = graph.add(Kind::Module, "apps".into(), String::new(), None);
        let file = graph.add(Kind::Module, "desktop".into(), String::new(), None);
        let symbol = graph.add(Kind::Symbol, "implementation".into(), String::new(), None);
        graph.link(0, folder, Relation::Contains);
        graph.link(folder, file, Relation::Contains);
        graph.link(file, symbol, Relation::Contains);
        let mut app = App::new(PathBuf::from("."), graph, Duration::ZERO);
        let mut term = Terminal::new(ratatui::backend::TestBackend::new(60, 20)).unwrap();
        let screen = |t: &mut Terminal<ratatui::backend::TestBackend>, a: &App| {
            t.draw(|f| a.draw(f)).unwrap();
            t.backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect::<String>()
        };
        let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        assert!(screen(&mut term, &app).contains("Product map"));
        assert!(!screen(&mut term, &app).contains("Map details"));
        app.key(key('i'));
        let detail = screen(&mut term, &app);
        assert!(detail.contains("Map details"));
        assert!(!detail.contains("Product map"));
        assert_eq!(app.left_id(), Some(folder));
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!app.flip_inspector);
        assert!(screen(&mut term, &app).contains("cande / demo / apps"));
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.focus, 1);
        assert!(screen(&mut term, &app).contains("implementation"));
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.focus, 2);
        assert!(screen(&mut term, &app).contains("Source preview"));
        app.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(app.focus, 1);
        app.key(key('1'));
        assert_eq!(app.scope, 0);
        assert!(app.at_product_overview());
    }
    #[test]
    fn map_direction_is_not_dive_and_all_items_remain_reachable() {
        let mut g = Graph::new("demo".into());
        let a = g.add(Kind::Module, "alpha".into(), String::new(), None);
        let b = g.add(Kind::Module, "beta".into(), String::new(), None);
        let child = g.add(Kind::Module, "child".into(), String::new(), None);
        g.link(0, a, Relation::Contains);
        g.link(0, b, Relation::Contains);
        g.link(a, child, Relation::Contains);
        let mut app = App::new(PathBuf::from("."), g, Duration::ZERO);
        let mut term = Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        term.draw(|f| app.draw(f)).unwrap();
        assert_eq!(app.left_id(), Some(a));
        app.key(key(KeyCode::Right));
        assert_eq!(app.left_id(), Some(b));
        assert_eq!(app.scope, 0);
        app.key(key(KeyCode::Char('h')));
        assert_eq!(app.left_id(), Some(a));
        app.key(key(KeyCode::Enter));
        assert_eq!(app.scope, a);
        assert_eq!(app.left_id(), Some(child));
        app.key(key(KeyCode::Backspace));
        assert_eq!(app.scope, 0);
        assert_eq!(app.left_id(), Some(a));
        // Even if a rectangle is omitted because of rounding, size-order
        // navigation can select it; arrows recover to a visible cell.
        *app.map_tiles.borrow_mut() = vec![(a, Rect::new(0, 0, 1, 1))];
        app.key(key(KeyCode::Char('n')));
        assert_eq!(app.left_id(), Some(b));
        app.key(key(KeyCode::Left));
        assert_eq!(app.left_id(), Some(a));
        assert!(matches!(app.key(key(KeyCode::Esc)), Action::None));
        assert!(matches!(app.key(key(KeyCode::Char('q'))), Action::Quit));
    }
    #[test]
    fn navigation_search_and_render() {
        let mut g = Graph::new("demo".into());
        let m = g.add(Kind::Module, "alpha".into(), String::new(), None);
        let s = g.add(Kind::Symbol, "hello".into(), String::new(), None);
        g.link(0, m, Relation::Contains);
        g.link(m, s, Relation::Contains);
        let mut a = App::new(PathBuf::from("."), g, Duration::ZERO);
        a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(a.selected(), Some(s));
        a.key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
        a.key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE));
        a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(a.selected(), Some(s));
        let mut t = Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        t.draw(|f| a.draw(f)).unwrap();
    }
}
