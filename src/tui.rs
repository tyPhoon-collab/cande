mod graph_lens;
mod interface_lens;
mod keys;
use keys::Cmd;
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

struct Navigation {
    view: View,
    mode: Mode,
    left: usize,
    middle: usize,
    focus: usize,
    scope: Id,
    scroll: u16,
    detail_from_middle: bool,
    flip_inspector: bool,
    graph_lens: Option<GraphLens>,
    interface_lens: Option<InterfaceLens>,
    lens_source: bool,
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
    trail: Vec<(Navigation, (View, Id, usize))>,
    help_open: bool,
    help_scroll: u16,
    help_page: Cell<u16>,
    help_max: Cell<u16>,
    page_rows: Cell<u16>,
    search_page: Cell<u16>,
    scroll_page: Cell<u16>,
    scroll_max: Cell<u16>,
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
            trail: Vec::new(),
            help_open: false,
            help_scroll: 0,
            help_page: Cell::new(1),
            help_max: Cell::new(0),
            page_rows: Cell::new(1),
            search_page: Cell::new(1),
            scroll_page: Cell::new(1),
            scroll_max: Cell::new(0),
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
        self.graph_lens = None;
        self.interface_lens = None;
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
    fn remembered_jump(&mut self, id: Id) {
        let from = Navigation {
            view: self.view,
            mode: self.mode,
            left: self.left,
            middle: self.middle,
            focus: self.focus,
            scope: self.scope,
            scroll: self.scroll,
            detail_from_middle: self.detail_from_middle,
            flip_inspector: self.flip_inspector,
            graph_lens: self.graph_lens.take(),
            interface_lens: self.interface_lens.take(),
            lens_source: self.lens_source,
        };
        self.jump(id);
        // Keep a bounded history of explicit jumps, not every cursor movement.
        if self.trail.len() == 128 {
            self.trail.remove(0);
        }
        self.trail.push((from, (self.view, self.scope, self.focus)));
    }
    fn restore_jump(&mut self) -> bool {
        if !self
            .trail
            .last()
            .is_some_and(|(_, landing)| *landing == (self.view, self.scope, self.focus))
        {
            return false;
        }
        let (from, _) = self.trail.pop().unwrap();
        self.view = from.view;
        self.mode = from.mode;
        self.left = from.left;
        self.middle = from.middle;
        self.focus = from.focus;
        self.scope = from.scope;
        self.scroll = from.scroll;
        self.detail_from_middle = from.detail_from_middle;
        self.flip_inspector = from.flip_inspector;
        self.graph_lens = from.graph_lens;
        self.interface_lens = from.interface_lens;
        self.lens_source = from.lens_source;
        self.map_tiles.borrow_mut().clear();
        true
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
                // the closest visible item in size order; Tab reaches all.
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
        if self.restore_jump() {
            return;
        }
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
            self.remembered_jump(self.selected().unwrap());
            return;
        }
        self.detail_from_middle = self.focus == 1;
        self.focus = 2;
        self.scroll = 0;
    }
    fn cycle_view(&mut self, delta: i32) {
        self.trail.clear();
        let views = [
            View::Structure,
            View::Entrypoints,
            View::Interfaces,
            View::Changes,
        ];
        let index = views.iter().position(|&v| v == self.view).unwrap() as i32;
        self.switch(views[(index + delta).rem_euclid(4) as usize]);
    }
    fn cycle_item(index: &mut usize, len: usize, delta: i32) {
        if len > 0 {
            *index = ((*index as i64 + i64::from(delta)).rem_euclid(len as i64)) as usize;
        }
    }
    fn scroll_by(&mut self, delta: i32) {
        self.scroll = (i32::from(self.scroll.min(self.scroll_max.get())) + delta)
            .clamp(0, i32::from(self.scroll_max.get())) as u16;
    }
    fn scroll_command(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Up => self.scroll_by(-1),
            Cmd::Down => self.scroll_by(1),
            Cmd::PageUp => self.scroll_by(-i32::from(self.scroll_page.get())),
            Cmd::PageDown => self.scroll_by(i32::from(self.scroll_page.get())),
            Cmd::Home => self.scroll = 0,
            Cmd::End => self.scroll = self.scroll_max.get(),
            _ => {}
        }
    }
    fn search_key(&mut self, key: KeyEvent, cmd: Option<Cmd>) {
        let Some(query) = self.search.as_mut() else {
            return;
        };
        if keys::accepts_text(key)
            && let KeyCode::Char(c) = key.code
        {
            if !c.is_control() {
                query.push(c);
                self.search_idx = 0;
            }
            return;
        }
        let len = self.graph.search(query).len();
        let ctrl_step = if key.modifiers == KeyModifiers::CONTROL {
            match key.code {
                KeyCode::Char('n') => Some(Cmd::Down),
                KeyCode::Char('p') => Some(Cmd::Up),
                _ => None,
            }
        } else {
            None
        };
        match ctrl_step.or(cmd) {
            Some(Cmd::Close) => self.search = None,
            Some(Cmd::Open) => {
                if let Some(&id) = self.graph.search(query).get(self.search_idx) {
                    self.remembered_jump(id);
                }
                self.search = None;
            }
            Some(Cmd::Down | Cmd::Next) => Self::shift(&mut self.search_idx, len, 1),
            Some(Cmd::Up | Cmd::Prev) => Self::shift(&mut self.search_idx, len, -1),
            Some(Cmd::PageDown) => {
                Self::shift(&mut self.search_idx, len, i32::from(self.search_page.get()))
            }
            Some(Cmd::PageUp) => Self::shift(
                &mut self.search_idx,
                len,
                -i32::from(self.search_page.get()),
            ),
            Some(Cmd::Home) => self.search_idx = 0,
            Some(Cmd::End) => self.search_idx = len.saturating_sub(1),
            Some(Cmd::Back) => {
                query.pop();
                self.search_idx = 0;
            }
            _ => {}
        }
    }
    fn key(&mut self, key: KeyEvent) -> Action {
        if key.kind == KeyEventKind::Release {
            return Action::None;
        }
        let cmd = keys::decode(key);
        if cmd == Some(Cmd::Quit) && key.modifiers == KeyModifiers::CONTROL {
            return Action::Quit;
        }
        if self.help_open {
            match cmd {
                Some(Cmd::Quit) => return Action::Quit,
                Some(Cmd::Close | Cmd::Back | Cmd::Help) => self.help_open = false,
                Some(Cmd::Up) => self.help_scroll = self.help_scroll.saturating_sub(1),
                Some(Cmd::Down) => {
                    self.help_scroll = self.help_scroll.saturating_add(1).min(self.help_max.get())
                }
                Some(Cmd::PageUp) => {
                    self.help_scroll = self.help_scroll.saturating_sub(self.help_page.get())
                }
                Some(Cmd::PageDown) => {
                    self.help_scroll = self
                        .help_scroll
                        .saturating_add(self.help_page.get())
                        .min(self.help_max.get())
                }
                Some(Cmd::Home) => self.help_scroll = 0,
                Some(Cmd::End) => self.help_scroll = self.help_max.get(),
                _ => {}
            }
            return Action::None;
        }
        // A printable question mark is search text, not a help shortcut.
        if cmd == Some(Cmd::Help) && (self.search.is_none() || key.code == KeyCode::F(1)) {
            self.help_open = true;
            self.help_scroll = 0;
            return Action::None;
        }
        if self.search.is_some() {
            self.search_key(key, cmd);
            return Action::None;
        }
        let Some(cmd) = cmd else { return Action::None };
        use Cmd::*;
        self.status.clear();
        match cmd {
            Quit => return Action::Quit,
            Map | Entry | Interfaces | Changes => {
                self.trail.clear();
                self.switch(match cmd {
                    Map => View::Structure,
                    Entry => View::Entrypoints,
                    Interfaces => View::Interfaces,
                    _ => View::Changes,
                });
            }
            NextView => self.cycle_view(1),
            PrevView => self.cycle_view(-1),
            Search => {
                self.search = Some(String::new());
                self.search_idx = 0;
            }
            Refresh => {
                self.trail.clear();
                self.lens_source = false;
                self.graph_lens = None;
                self.interface_lens = None;
                self.refresh();
            }
            _ => return self.navigate(cmd),
        }
        Action::None
    }
    fn navigate(&mut self, cmd: Cmd) -> Action {
        use Cmd::*;
        if self.lens_source {
            match cmd {
                Back | Close | Inspector | Graph => {
                    self.lens_source = false;
                    self.scroll = 0;
                }
                Editor => {
                    if let Some(id) = self.preview_target() {
                        return Action::Editor(id);
                    }
                }
                _ => self.scroll_command(cmd),
            }
            return Action::None;
        }
        if cmd == Inspector && self.focus != 2 {
            self.flip_inspector = !self.flip_inspector;
            self.scroll = 0;
            return Action::None;
        }
        if matches!(cmd, Close | Back) && self.inspector_only.get() {
            self.flip_inspector = false;
            self.scroll = 0;
            return Action::None;
        }
        // On a compact inspector, page keys operate on its actual content.
        if self.inspector_only.get()
            && (self.graph_lens.is_some()
                || self.interface_lens.is_some()
                || self.at_product_overview())
            && matches!(cmd, Up | Down | PageUp | PageDown | Home | End)
        {
            self.scroll_command(cmd);
            return Action::None;
        }
        let page = i32::from(self.page_rows.get());
        if let Some(lens) = self.graph_lens.as_mut() {
            match cmd {
                Graph | Close => {
                    self.graph_lens = None;
                    self.flip_inspector = false;
                }
                Back => {
                    if !lens.back() {
                        self.graph_lens = None;
                    }
                    self.flip_inspector = false;
                }
                Left => lens.move_horizontal(-1),
                Right => lens.move_horizontal(1),
                Up => lens.move_vertical(&self.graph, -1),
                Down => lens.move_vertical(&self.graph, 1),
                Next => lens.cycle_item(&self.graph, 1),
                Prev => lens.cycle_item(&self.graph, -1),
                PageUp => lens.move_vertical(&self.graph, -page),
                PageDown => lens.move_vertical(&self.graph, page),
                Home => lens.move_vertical(&self.graph, -i32::MAX),
                End => lens.move_vertical(&self.graph, i32::MAX),
                Open => {
                    if lens.at_center() {
                        self.lens_source = true;
                    } else {
                        lens.enter(&self.graph);
                    }
                    self.flip_inspector = false;
                }
                Editor => {
                    if let Some(id) = lens.selected_module(&self.graph) {
                        return Action::Editor(id);
                    }
                }
                _ => {}
            }
            self.scroll = 0;
            return Action::None;
        }
        if let Some(lens) = self.interface_lens.as_mut() {
            match cmd {
                Graph | Close | Back => {
                    self.interface_lens = None;
                    self.flip_inspector = false;
                }
                Left => lens.move_horizontal(-1),
                Right => lens.move_horizontal(1),
                Up => lens.move_vertical(&self.graph, -1),
                Down => lens.move_vertical(&self.graph, 1),
                Next => lens.cycle_item(&self.graph, 1),
                Prev => lens.cycle_item(&self.graph, -1),
                PageUp => lens.move_vertical(&self.graph, -page),
                PageDown => lens.move_vertical(&self.graph, page),
                Home => lens.move_vertical(&self.graph, -i32::MAX),
                End => lens.move_vertical(&self.graph, i32::MAX),
                Open => {
                    if lens.selected(&self.graph).is_some() {
                        self.lens_source = true;
                        self.flip_inspector = false;
                    }
                }
                Editor => {
                    if let Some(id) = lens.selected(&self.graph)
                        && self.graph.nodes[id].kind == Kind::InterfaceSite
                    {
                        return Action::Editor(id);
                    }
                }
                Imports => {
                    if let Some(module) = lens
                        .selected(&self.graph)
                        .and_then(|id| self.graph.module_for(id))
                    {
                        self.graph_lens = Some(GraphLens::new(module));
                    }
                }
                _ => {}
            }
            self.scroll = 0;
            return Action::None;
        }
        if self.at_product_overview()
            && let Some(direction) = match cmd {
                Left => Some(MapDirection::Left),
                Right => Some(MapDirection::Right),
                Up => Some(MapDirection::Up),
                Down => Some(MapDirection::Down),
                _ => None,
            }
        {
            self.move_map(direction);
            return Action::None;
        }
        if matches!(
            cmd,
            Next | Prev | PageUp | PageDown | Home | End | Up | Down
        ) {
            if self.focus == 2 {
                self.scroll_command(cmd);
                return Action::None;
            }
            let (len, index) = if self.focus == 0 {
                (self.left_nodes().len(), &mut self.left)
            } else {
                (self.middle_nodes().len(), &mut self.middle)
            };
            match cmd {
                Next => Self::cycle_item(index, len, 1),
                Prev => Self::cycle_item(index, len, -1),
                PageUp => Self::shift(index, len, -page),
                PageDown => Self::shift(index, len, page),
                Home => *index = 0,
                End => *index = len.saturating_sub(1),
                Up => Self::shift(index, len, -1),
                Down => Self::shift(index, len, 1),
                _ => {}
            }
            if self.focus == 0 {
                self.reset_detail();
            } else {
                self.scroll = 0;
            }
            return Action::None;
        }
        match cmd {
            Back => self.back(),
            Close => {
                if self.focus != 0 {
                    self.back();
                }
            }
            Left => self.move_pane(false),
            Right => self.move_pane(true),
            Graph => {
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
            Depends | UsedBy => {
                let Some(module) = self.selected().and_then(|id| self.graph.module_for(id)) else {
                    self.status = "Select a source entry or module first".into();
                    return Action::None;
                };
                self.remembered_jump(module);
                self.mode = if cmd == Depends {
                    Mode::DependsOn
                } else {
                    Mode::UsedBy
                };
                self.middle = 0;
                self.focus = 1;
                self.scroll = 0;
                if let Some((_, landing)) = self.trail.last_mut() {
                    *landing = (self.view, self.scope, self.focus);
                }
            }
            Overview => {
                self.mode = Mode::Overview;
                self.middle = 0;
                self.scroll = 0;
            }
            Open => self.enter_selection(),
            Editor => {
                if let Some(id) = self.preview_target() {
                    return Action::Editor(id);
                }
            }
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
            self.search_page.set(area.height.saturating_sub(2).max(1));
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
    fn scroll_viewport(&self, lines: &[Line<'static>], area: Rect) -> u16 {
        let page = area.height.saturating_sub(2).max(1);
        let width = area.width.saturating_sub(2);
        // Use the same wrapping algorithm as the widget, including wide characters.
        let count = Paragraph::new(lines.to_vec())
            .wrap(Wrap { trim: false })
            .line_count(width);
        let max = count
            .saturating_sub(usize::from(page))
            .min(usize::from(u16::MAX)) as u16;
        self.scroll_page.set(page);
        self.scroll_max.set(max);
        self.scroll.min(max)
    }
    fn draw_help(&self, frame: &mut Frame, area: Rect) {
        if !self.help_open {
            return;
        }
        let page = area.height.saturating_sub(2).max(1);
        let mut lines = vec![
            Line::styled(
                "Navigation & shortcuts",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Line::raw("Actions depend on the current view. In search, type normally."),
            Line::raw("Search: arrows, Tab/Shift+Tab, Ctrl+N/P select; Enter jump; Esc cancel."),
            Line::raw("Help: arrows / PgUp / PgDn scroll; Esc or F1 close."),
            Line::raw(""),
        ];
        lines.extend(keys::help().map(Line::raw));
        let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
        let count = paragraph.line_count(area.width.saturating_sub(2));
        let max = count
            .saturating_sub(usize::from(page))
            .min(usize::from(u16::MAX)) as u16;
        self.help_page.set(page);
        self.help_max.set(max);
        frame.render_widget(ratatui::widgets::Clear, area);
        frame.render_widget(
            paragraph
                .block(border("Keyboard help", true))
                .scroll((self.help_scroll.min(max), 0)),
            area,
        );
    }
    fn footer(&self, inspector_hint: &str) -> String {
        use Cmd::*;
        if self.help_open {
            return [keys::hint(Close, "close"), "PgUp/PgDn scroll".into()].join(" · ");
        }
        if self.search.is_some() {
            return [
                keys::hint(Open, "jump"),
                keys::hint(Close, "cancel"),
                "F1 help".into(),
            ]
            .join(" · ");
        }
        let mut hints = vec![keys::hint(Help, "help")];
        if self.lens_source
            || self.focus == 2 && self.graph_lens.is_none() && self.interface_lens.is_none()
        {
            hints.extend([
                "PgUp/PgDn scroll".into(),
                keys::hint(Back, "back"),
                keys::hint(Editor, "editor"),
            ]);
        } else {
            hints.extend([
                "arrows/hjkl move".into(),
                keys::hint(Open, "open"),
                keys::hint(Back, "back"),
                keys::hint(Next, "next"),
            ]);
            hints.push(inspector_hint.into());
        }
        hints.push(keys::hint(Search, "search"));
        hints.join(" · ")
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
        self.page_rows.set(
            workspace
                .main
                .unwrap_or(body)
                .height
                .saturating_sub(2)
                .max(1),
        );
        let inspector_hint = match (workspace.main, workspace.inspector) {
            (None, Some(_)) => "i canvas",
            (Some(_), Some(_)) => "i hide details",
            _ => "i details",
        };
        if self.lens_source && in_graph {
            self.draw_preview(frame, body, true);
        } else if let Some(lens) = &self.graph_lens {
            let preview = self.preview();
            let scroll = workspace
                .inspector
                .map_or(0, |area| self.scroll_viewport(&preview, area));
            lens.draw(frame, workspace, &self.graph, preview, scroll);
        } else if let Some(lens) = &self.interface_lens {
            let preview = self.preview();
            let scroll = workspace
                .inspector
                .map_or(0, |area| self.scroll_viewport(&preview, area));
            lens.draw(
                frame,
                workspace,
                &self.graph,
                self.active_changes(),
                preview,
                scroll,
            );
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
                let preview = self.product_overview();
                let scroll = self.scroll_viewport(&preview, area);
                frame.render_widget(
                    Paragraph::new(preview)
                        .block(border("Map details", workspace.main.is_none()))
                        .wrap(Wrap { trim: false })
                        .scroll((scroll, 0)),
                    area,
                );
            }
        } else if self.focus == 2 {
            self.draw_preview(frame, body, true);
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
        }
        let footer = self.footer(inspector_hint);
        frame.render_widget(
            Paragraph::new(footer)
                .block(Block::default().borders(Borders::TOP))
                .wrap(Wrap { trim: true }),
            sections[2],
        );
        self.draw_search(frame, bounds);
        self.draw_help(frame, body);
    }
    fn draw_preview(&self, frame: &mut Frame, area: Rect, active: bool) {
        let preview = self.preview();
        let scroll = self.scroll_viewport(&preview, area);
        frame.render_widget(
            Paragraph::new(preview)
                .block(border("Source preview", active))
                .wrap(Wrap { trim: false })
                .scroll((scroll, 0)),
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
        g.set_entry_target(entry, symbol);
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
        g.nodes[handler].site_role = Some(crate::model::SiteRole::Handler);
        g.nodes[caller].site_role = Some(crate::model::SiteRole::Caller);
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
        app.key(key(KeyCode::Tab));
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
    #[test]
    fn keyboard_contract_and_search_input_are_separate() {
        let mut g = Graph::new("demo".into());
        let m = g.add(Kind::Module, "alpha".into(), String::new(), None);
        g.link(0, m, Relation::Contains);
        let mut a = App::new(PathBuf::from("."), g, Duration::ZERO);
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        for c in ['e', 'q', '1', 'r', 'g'] {
            assert!(matches!(
                a.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)),
                Action::None
            ));
        }
        assert!(a.view == View::Structure);
        assert!(a.graph_lens.is_none());
        a.key(key(KeyCode::Char(']')));
        assert!(a.view == View::Entrypoints);
        a.key(key(KeyCode::Char('[')));
        assert!(a.view == View::Structure);
        a.key(key(KeyCode::Char('/')));
        for c in ['q', '1', 'h', '?'] {
            a.key(key(KeyCode::Char(c)));
        }
        a.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL));
        assert_eq!(a.search.as_deref(), Some("q1h?"));
        a.key(key(KeyCode::F(1)));
        assert!(a.help_open);
        a.key(key(KeyCode::Esc));
        assert!(!a.help_open);
        assert_eq!(a.search.as_deref(), Some("q1h?"));
        a.key(key(KeyCode::Backspace));
        assert_eq!(a.search.as_deref(), Some("q1h"));
        a.key(key(KeyCode::Esc));
        assert!(a.search.is_none());
        assert!(matches!(
            a.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Action::Quit
        ));
    }
    #[test]
    fn tab_pages_and_help_are_responsive() {
        let mut g = Graph::new("demo".into());
        for i in 0..40 {
            let id = g.add(Kind::Module, format!("mod-{i:02}"), String::new(), None);
            g.link(0, id, Relation::Contains);
        }
        let mut a = App::new(PathBuf::from("."), g, Duration::ZERO);
        let mut t = Terminal::new(ratatui::backend::TestBackend::new(60, 18)).unwrap();
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        t.draw(|f| a.draw(f)).unwrap();
        assert_eq!(a.left, 0);
        a.key(key(KeyCode::Tab));
        assert_eq!(a.left, 1);
        a.key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert_eq!(a.left, 0);
        a.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT));
        assert_eq!(a.left, 39);
        a.key(key(KeyCode::Home));
        assert_eq!(a.left, 0);
        a.key(key(KeyCode::PageDown));
        assert_eq!(a.left, usize::from(a.page_rows.get()));
        a.key(key(KeyCode::End));
        assert_eq!(a.left, 39);
        a.key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::SHIFT));
        assert!(a.help_open);
        t.draw(|f| a.draw(f)).unwrap();
        let screen: String = t
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(screen.contains("Keyboard help"));
        a.key(key(KeyCode::PageDown));
        assert_eq!(a.help_scroll, a.help_page.get().min(a.help_max.get()));
        a.key(key(KeyCode::End));
        assert_eq!(a.help_scroll, a.help_max.get());
        a.key(key(KeyCode::Esc));
        assert!(!a.help_open);
        assert_eq!(a.left, 39);
        // Wrapped source uses the real viewport, never a fixed five-line step.
        let lines = vec![Line::raw("a long line ".repeat(10)); 20];
        a.focus = 2;
        let area = Rect::new(0, 0, 30, 12);
        assert_eq!(a.scroll_viewport(&lines, area), 0);
        assert!(a.scroll_max.get() > 20);
        a.key(key(KeyCode::PageDown));
        assert_eq!(a.scroll, 10);
        a.key(key(KeyCode::End));
        assert_eq!(a.scroll, a.scroll_max.get());
        a.key(key(KeyCode::Down));
        assert_eq!(a.scroll, a.scroll_max.get());
        a.key(key(KeyCode::Home));
        assert_eq!(a.scroll, 0);
    }
    #[test]
    fn search_jump_returns_to_previous_view_and_selection() {
        let mut g = Graph::new("demo".into());
        let module = g.add(Kind::Module, "alpha".into(), String::new(), None);
        let group = g.add(Kind::EntryGroup, "Launch".into(), String::new(), None);
        g.link(0, module, Relation::Contains);
        g.link(0, group, Relation::Contains);
        let mut a = App::new(PathBuf::from("."), g, Duration::ZERO);
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        a.key(key(KeyCode::Char('2')));
        assert_eq!(a.left_id(), Some(group));
        a.key(key(KeyCode::Char('/')));
        for c in "alpha".chars() {
            a.key(key(KeyCode::Char(c)));
        }
        a.key(key(KeyCode::Enter));
        assert!(a.view == View::Structure);
        assert_eq!(a.left_id(), Some(module));
        a.key(key(KeyCode::Backspace));
        assert!(a.view == View::Entrypoints);
        assert_eq!(a.left_id(), Some(group));
    }
}
