mod graph_lens;
mod interface_lens;
mod keys;
use keys::Cmd;
mod preview;
mod product_map;
mod render;
mod terminal;
mod workspace;
use graph_lens::GraphLens;
use interface_lens::InterfaceLens;
use product_map::{MapDirection, ProductMap};
use workspace::{Workspace, WorkspaceRole};

use crate::{
    analyzer,
    changes::ChangeLens,
    highlight::PreviewCache,
    model::{Graph, Id, Kind, Relation},
};
use crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap},
};
use std::{
    cell::{Cell, RefCell},
    error::Error,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum View {
    #[default]
    Structure,
    Entrypoints,
    Interfaces,
    Changes,
}
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Mode {
    #[default]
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Focus {
    #[default]
    Map,
    Items,
    Source,
}

#[derive(Default)]
struct Navigation {
    view: View,
    mode: Mode,
    left: usize,
    middle: usize,
    focus: Focus,
    scope: Id,
    scroll: u16,
    detail_from_middle: bool,
    flip_inspector: bool,
    graph_lens: Option<GraphLens>,
    interface_lens: Option<InterfaceLens>,
    lens_source: bool,
}

struct SelectionIdentity {
    kind: Kind,
    name: String,
    group_detail: Option<String>,
    path: Option<String>,
}
impl SelectionIdentity {
    fn of(node: &crate::model::Node) -> Self {
        Self {
            kind: node.kind,
            name: node.name.clone(),
            group_detail: (node.kind == Kind::EntryGroup).then(|| node.detail.clone()),
            path: node.location.as_ref().map(|loc| loc.path.clone()),
        }
    }
    fn resolve<'a>(&self, graph: &'a Graph) -> Option<&'a crate::model::Node> {
        let mut candidates = graph.nodes().iter().filter(|node| {
            node.kind == self.kind
                && node.name == self.name
                && self.group_detail.as_ref().is_none_or(|d| d == &node.detail)
                && node.location.as_ref().map(|loc| loc.path.as_str()) == self.path.as_deref()
        });
        let first = candidates.next()?;
        if candidates.next().is_none() {
            return Some(first);
        }
        // Same-name declarations can move or be reordered. Don't guess their identity.
        None
    }
}

// Geometry measured by the renderer; not part of navigation history.
struct Viewport {
    map_tiles: RefCell<Vec<(Id, Rect)>>,
    map_visible: Cell<bool>,
    inspector_only: Cell<bool>,
    help_page: Cell<u16>,
    help_max: Cell<u16>,
    page_rows: Cell<u16>,
    search_page: Cell<u16>,
    scroll_page: Cell<u16>,
    scroll_max: Cell<u16>,
}
impl Default for Viewport {
    fn default() -> Self {
        Self {
            map_tiles: RefCell::new(Vec::new()),
            map_visible: Cell::new(false),
            inspector_only: Cell::new(false),
            help_page: Cell::new(1),
            help_max: Cell::new(0),
            page_rows: Cell::new(1),
            search_page: Cell::new(1),
            scroll_page: Cell::new(1),
            scroll_max: Cell::new(0),
        }
    }
}

// A double-click must target the same displayed tile, in the same scope.
const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(400);

struct MapClick {
    scope: Id,
    id: Id,
    rect: Rect,
    column: u16,
    row: u16,
    at: Instant,
}

struct App {
    root: PathBuf,
    graph: Graph,
    elapsed: Duration,
    nav: Navigation,
    viewport: Viewport,
    search: Option<String>,
    search_idx: usize,
    status: String,
    preview_cache: RefCell<PreviewCache>,
    changes: Option<Result<ChangeLens, String>>,
    product_map: ProductMap,
    trail: Vec<(Navigation, (View, Id, Focus))>,
    help_open: bool,
    help_scroll: u16,
    last_map_click: Option<MapClick>,
}
impl App {
    fn new(root: PathBuf, graph: Graph, elapsed: Duration) -> Self {
        let product_map = ProductMap::new(&graph, None);
        Self {
            root,
            graph,
            elapsed,
            nav: Navigation::default(),
            viewport: Viewport::default(),
            search: None,
            search_idx: 0,
            status: String::new(),
            preview_cache: RefCell::new(PreviewCache::default()),
            changes: None,
            product_map,
            trail: Vec::new(),
            help_open: false,
            help_scroll: 0,
            last_map_click: None,
        }
    }
    fn left_nodes(&self) -> Vec<Id> {
        match self.nav.view {
            View::Structure => self
                .product_map
                .sorted(&self.graph, self.graph.child_modules(self.nav.scope)),
            View::Entrypoints => self.graph.entry_children(self.nav.scope),
            View::Interfaces => self.graph.interface_children(self.nav.scope),
            View::Changes => self
                .changes
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .map(|l| l.matches.keys().copied().collect())
                .unwrap_or_default(),
        }
    }
    fn left_id(&self) -> Option<Id> {
        self.left_nodes().get(self.nav.left).copied()
    }
    fn middle_nodes(&self) -> Vec<Id> {
        let Some(id) = self.left_id() else {
            return Vec::new();
        };
        if self.nav.view == View::Changes {
            return self
                .changes
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .and_then(|l| l.matches.get(&id))
                .cloned()
                .unwrap_or_default();
        }
        if self.nav.view == View::Interfaces {
            return self.graph.interface_children(id);
        }
        if self.graph.nodes()[id].kind == Kind::EntryGroup {
            return self.graph.entry_children(id);
        }
        let Some(module) = self.graph.module_for(id) else {
            return Vec::new();
        };
        match self.nav.mode {
            Mode::DependsOn => self.graph.outgoing(module, Relation::Imports),
            Mode::UsedBy => self.graph.incoming(module, Relation::Imports),
            Mode::Overview => {
                let mut nodes = if self.nav.view == View::Entrypoints {
                    self.graph.outgoing(id, Relation::Exposes)
                } else {
                    self.graph
                        .outgoing(module, Relation::Contains)
                        .into_iter()
                        .filter(|&i| {
                            matches!(self.graph.nodes()[i].kind, Kind::Symbol | Kind::Module)
                        })
                        .collect()
                };
                if self.nav.view == View::Entrypoints {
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
        if self.nav.focus == Focus::Map
            || (self.nav.focus == Focus::Source && !self.nav.detail_from_middle)
        {
            self.left_id()
        } else {
            self.middle_nodes()
                .get(self.nav.middle)
                .copied()
                .or(self.left_id())
        }
    }
    fn reset_detail(&mut self) {
        self.nav.middle = 0;
        self.nav.scroll = 0;
        self.nav.mode = Mode::Overview;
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
        self.nav.view = view;
        self.nav.graph_lens = None;
        self.nav.interface_lens = None;
        self.nav.flip_inspector = false;
        self.nav.lens_source = false;
        self.viewport.map_tiles.borrow_mut().clear();
        if matches!(view, View::Structure | View::Changes) {
            self.load_changes();
        }
        self.nav.scope = 0;
        self.nav.left = 0;
        self.nav.focus = Focus::Map;
        self.nav.detail_from_middle = false;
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
        let kind = self.graph.nodes()[id].kind;
        if matches!(kind, Kind::Entrypoint | Kind::EntryGroup) {
            self.switch(View::Entrypoints);
            self.nav.scope = self.graph.entry_parent(id);
            if let Some(i) = self.left_nodes().iter().position(|&n| n == id) {
                self.nav.left = i;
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
            self.nav.scope = self.graph.interface_parent(entry);
            if let Some(i) = self.left_nodes().iter().position(|&n| n == entry) {
                self.nav.left = i;
            }
            if kind == Kind::InterfaceSite {
                self.nav.focus = Focus::Items;
                if let Some(i) = self.middle_nodes().iter().position(|&n| n == id) {
                    self.nav.middle = i;
                }
            }
        } else if let Some(module) = self.graph.module_for(id) {
            self.switch(View::Structure);
            self.nav.scope = self.graph.module_parent(module);
            if let Some(i) = self.left_nodes().iter().position(|&n| n == module) {
                self.nav.left = i;
            }
            if kind == Kind::Symbol {
                self.nav.focus = Focus::Items;
                if let Some(i) = self.middle_nodes().iter().position(|&n| n == id) {
                    self.nav.middle = i;
                }
            }
        }
    }
    fn remembered_jump(&mut self, id: Id) {
        let from = std::mem::take(&mut self.nav);
        self.jump(id);
        // Keep a bounded history of explicit jumps, not every cursor movement.
        if self.trail.len() == 128 {
            self.trail.remove(0);
        }
        self.trail
            .push((from, (self.nav.view, self.nav.scope, self.nav.focus)));
    }
    fn restore_jump(&mut self) -> bool {
        if !self
            .trail
            .last()
            .is_some_and(|(_, landing)| *landing == (self.nav.view, self.nav.scope, self.nav.focus))
        {
            return false;
        }
        let (from, _) = self.trail.pop().unwrap();
        self.nav = from;
        self.viewport.map_tiles.borrow_mut().clear();
        true
    }
    fn dive(&mut self) -> bool {
        if self.nav.focus != Focus::Map {
            return false;
        }
        let Some(id) = self.left_id() else {
            return false;
        };
        let children = match self.nav.view {
            View::Structure => self.graph.child_modules(id),
            View::Entrypoints => self.graph.entry_children(id),
            View::Interfaces if self.graph.nodes()[id].kind == Kind::InterfaceGroup => {
                self.graph.interface_children(id)
            }
            View::Interfaces | View::Changes => vec![],
        };
        if children.is_empty() {
            return false;
        }
        self.nav.scope = id;
        self.nav.left = 0;
        self.reset_detail();
        true
    }
    fn refresh(&mut self) {
        let current = if self.nav.graph_lens.is_some() || self.nav.interface_lens.is_some() {
            self.preview_target().or_else(|| self.selected())
        } else {
            self.selected()
        }
        .map(|id| SelectionIdentity::of(&self.graph.nodes()[id]));
        let start = Instant::now();
        match analyzer::index(&self.root) {
            Ok(g) => {
                self.nav.graph_lens = None;
                self.nav.interface_lens = None;
                self.nav.lens_source = false;
                self.nav.flip_inspector = false;
                self.viewport.map_tiles.borrow_mut().clear();
                self.graph = g;
                self.changes = if matches!(self.nav.view, View::Changes | View::Structure) {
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
                self.nav.scope = 0;
                self.nav.left = 0;
                self.reset_detail();
                self.nav.focus = Focus::Map;
                if let Some(n) = current.and_then(|identity| identity.resolve(&self.graph)) {
                    if self.nav.view == View::Changes {
                        let id = n.id;
                        let left = self.left_nodes();
                        if let Some(i) = left.iter().position(|&x| x == id) {
                            self.nav.left = i;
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
                            self.nav.left = i;
                            self.nav.focus = Focus::Items;
                            self.nav.middle = site;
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
    fn mouse(&mut self, event: MouseEvent, now: Instant) -> bool {
        // Releases and motion do not select anything; dragging cancels a pair.
        match event.kind {
            MouseEventKind::Moved | MouseEventKind::Up(_) => return false,
            MouseEventKind::Down(MouseButton::Left) if event.modifiers.is_empty() => {}
            _ => {
                self.last_map_click = None;
                return false;
            }
        }
        let previous = self.last_map_click.take();
        if !self.viewport.map_visible.get()
            || self.help_open
            || self.search.is_some()
            || !self.at_product_overview()
            || self.nav.graph_lens.is_some()
            || self.nav.interface_lens.is_some()
        {
            return false;
        }
        let hit = self
            .viewport
            .map_tiles
            .borrow()
            .iter()
            .find_map(|&(id, rect)| {
                (event.column >= rect.x
                    && event.column < rect.right()
                    && event.row >= rect.y
                    && event.row < rect.bottom())
                .then_some((id, rect))
            });
        let Some((id, rect)) = hit else { return false };
        let Some(index) = self.left_nodes().iter().position(|&n| n == id) else {
            return false;
        };
        let double = previous.is_some_and(|click| {
            click.scope == self.nav.scope
                && click.id == id
                && click.rect == rect
                && self.left_id() == Some(id)
                && click.column.abs_diff(event.column) <= 1
                && click.row.abs_diff(event.row) <= 1
                && now.saturating_duration_since(click.at) <= DOUBLE_CLICK_INTERVAL
        });
        self.status.clear();
        self.nav.left = index;
        self.reset_detail();
        if double {
            self.viewport.map_visible.set(false);
            self.enter_selection();
        } else {
            self.last_map_click = Some(MapClick {
                scope: self.nav.scope,
                id,
                rect,
                column: event.column,
                row: event.row,
                at: now,
            });
        }
        true
    }
    fn event(&mut self, event: Event, now: Instant) -> Option<Action> {
        match event {
            Event::Key(key) => Some(self.key(key)),
            Event::Mouse(mouse) => self.mouse(mouse, now).then_some(Action::None),
            Event::Resize(_, _) => {
                self.last_map_click = None;
                self.viewport.map_visible.set(false);
                Some(Action::None)
            }
            Event::FocusLost => {
                self.last_map_click = None;
                None
            }
            _ => None,
        }
    }
    fn move_map(&mut self, direction: MapDirection) {
        let ids = self.left_nodes();
        let Some(selected) = ids.get(self.nav.left).copied() else {
            return;
        };
        let target = {
            let tiles = self.viewport.map_tiles.borrow();
            if tiles.iter().any(|(id, _)| *id == selected) {
                product_map::neighbor(&tiles, selected, direction)
            } else {
                // A rounded-away tile has no geometric position. Recover to
                // the closest visible item in size order; Tab reaches all.
                ids.iter()
                    .enumerate()
                    .filter(|(_, id)| tiles.iter().any(|(tile, _)| tile == *id))
                    .min_by_key(|(index, _)| index.abs_diff(self.nav.left))
                    .map(|(_, id)| *id)
            }
        };
        if let Some(index) = target.and_then(|id| ids.iter().position(|&n| n == id)) {
            self.nav.left = index;
            self.reset_detail();
        }
    }
    fn back(&mut self) {
        if self.restore_jump() {
            return;
        }
        self.nav.flip_inspector = false;
        match self.nav.focus {
            Focus::Source => {
                self.nav.focus = if self.nav.detail_from_middle {
                    Focus::Items
                } else {
                    Focus::Map
                };
                self.nav.scroll = 0;
            }
            Focus::Items => {
                self.nav.focus = Focus::Map;
                self.reset_detail();
            }
            _ if self.nav.scope != 0 => self.jump(self.nav.scope),
            _ => {}
        }
    }
    fn move_pane(&mut self, right: bool) {
        if right {
            if self.nav.focus == Focus::Map && !self.middle_nodes().is_empty() {
                self.nav.focus = Focus::Items;
            } else if self.nav.focus == Focus::Items {
                self.nav.detail_from_middle = true;
                self.nav.focus = Focus::Source;
            }
        } else if self.nav.focus != Focus::Map {
            self.nav.focus = if self.nav.focus == Focus::Source && self.nav.detail_from_middle {
                Focus::Items
            } else {
                Focus::Map
            };
        }
        self.nav.flip_inspector = false;
        self.nav.scroll = 0;
    }
    fn enter_selection(&mut self) {
        self.nav.flip_inspector = false;
        if self.nav.focus == Focus::Source || self.dive() || self.selected().is_none() {
            return;
        }
        if self.nav.focus == Focus::Map && !self.middle_nodes().is_empty() {
            self.nav.focus = Focus::Items;
            self.nav.scroll = 0;
            return;
        }
        if self.nav.focus == Focus::Items
            && self.selected().is_some_and(|id| {
                matches!(
                    self.graph.nodes()[id].kind,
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
        self.nav.detail_from_middle = self.nav.focus == Focus::Items;
        self.nav.focus = Focus::Source;
        self.nav.scroll = 0;
    }
    fn cycle_view(&mut self, delta: i32) {
        self.trail.clear();
        let views = [
            View::Structure,
            View::Entrypoints,
            View::Interfaces,
            View::Changes,
        ];
        let index = views.iter().position(|&v| v == self.nav.view).unwrap() as i32;
        self.switch(views[(index + delta).rem_euclid(4) as usize]);
    }
    fn cycle_item(index: &mut usize, len: usize, delta: i32) {
        if len > 0 {
            *index = ((*index as i64 + i64::from(delta)).rem_euclid(len as i64)) as usize;
        }
    }
    fn scroll_by(&mut self, delta: i32) {
        self.nav.scroll = (i32::from(self.nav.scroll.min(self.viewport.scroll_max.get())) + delta)
            .clamp(0, i32::from(self.viewport.scroll_max.get())) as u16;
    }
    fn scroll_command(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Up => self.scroll_by(-1),
            Cmd::Down => self.scroll_by(1),
            Cmd::PageUp => self.scroll_by(-i32::from(self.viewport.scroll_page.get())),
            Cmd::PageDown => self.scroll_by(i32::from(self.viewport.scroll_page.get())),
            Cmd::Home => self.nav.scroll = 0,
            Cmd::End => self.nav.scroll = self.viewport.scroll_max.get(),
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
            Some(Cmd::PageDown) => Self::shift(
                &mut self.search_idx,
                len,
                i32::from(self.viewport.search_page.get()),
            ),
            Some(Cmd::PageUp) => Self::shift(
                &mut self.search_idx,
                len,
                -i32::from(self.viewport.search_page.get()),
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
        self.last_map_click = None;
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
                    self.help_scroll = self
                        .help_scroll
                        .saturating_add(1)
                        .min(self.viewport.help_max.get())
                }
                Some(Cmd::PageUp) => {
                    self.help_scroll = self
                        .help_scroll
                        .saturating_sub(self.viewport.help_page.get())
                }
                Some(Cmd::PageDown) => {
                    self.help_scroll = self
                        .help_scroll
                        .saturating_add(self.viewport.help_page.get())
                        .min(self.viewport.help_max.get())
                }
                Some(Cmd::Home) => self.help_scroll = 0,
                Some(Cmd::End) => self.help_scroll = self.viewport.help_max.get(),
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
                self.refresh();
            }
            _ => return self.navigate(cmd),
        }
        Action::None
    }
    fn navigate(&mut self, cmd: Cmd) -> Action {
        use Cmd::*;
        if self.nav.lens_source {
            match cmd {
                Back | Close | Inspector | Graph => {
                    self.nav.lens_source = false;
                    self.nav.scroll = 0;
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
        if cmd == Inspector && self.nav.focus != Focus::Source {
            self.nav.flip_inspector = !self.nav.flip_inspector;
            self.nav.scroll = 0;
            return Action::None;
        }
        if matches!(cmd, Close | Back) && self.viewport.inspector_only.get() {
            self.nav.flip_inspector = false;
            self.nav.scroll = 0;
            return Action::None;
        }
        // On a compact inspector, page keys operate on its actual content.
        if self.viewport.inspector_only.get()
            && (self.nav.graph_lens.is_some()
                || self.nav.interface_lens.is_some()
                || self.at_product_overview())
            && matches!(cmd, Up | Down | PageUp | PageDown | Home | End)
        {
            self.scroll_command(cmd);
            return Action::None;
        }
        let page = i32::from(self.viewport.page_rows.get());
        if let Some(lens) = self.nav.graph_lens.as_mut() {
            match cmd {
                Graph | Close => {
                    self.nav.graph_lens = None;
                    self.nav.flip_inspector = false;
                }
                Back => {
                    if !lens.back() {
                        self.nav.graph_lens = None;
                    }
                    self.nav.flip_inspector = false;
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
                        self.nav.lens_source = true;
                    } else {
                        lens.enter(&self.graph);
                    }
                    self.nav.flip_inspector = false;
                }
                Editor => {
                    if let Some(id) = lens.selected_module(&self.graph) {
                        return Action::Editor(id);
                    }
                }
                _ => {}
            }
            self.nav.scroll = 0;
            return Action::None;
        }
        if let Some(lens) = self.nav.interface_lens.as_mut() {
            match cmd {
                Graph | Close | Back => {
                    self.nav.interface_lens = None;
                    self.nav.flip_inspector = false;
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
                        self.nav.lens_source = true;
                        self.nav.flip_inspector = false;
                    }
                }
                Editor => {
                    if let Some(id) = lens.selected(&self.graph)
                        && self.graph.nodes()[id].kind == Kind::InterfaceSite
                    {
                        return Action::Editor(id);
                    }
                }
                Imports => {
                    if let Some(module) = lens
                        .selected(&self.graph)
                        .and_then(|id| self.graph.module_for(id))
                    {
                        self.nav.graph_lens = Some(GraphLens::new(module));
                    }
                }
                _ => {}
            }
            self.nav.scroll = 0;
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
            if self.nav.focus == Focus::Source {
                self.scroll_command(cmd);
                return Action::None;
            }
            let (len, index) = if self.nav.focus == Focus::Map {
                (self.left_nodes().len(), &mut self.nav.left)
            } else {
                (self.middle_nodes().len(), &mut self.nav.middle)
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
            if self.nav.focus == Focus::Map {
                self.reset_detail();
            } else {
                self.nav.scroll = 0;
            }
            return Action::None;
        }
        match cmd {
            Back => self.back(),
            Close => {
                if self.nav.focus != Focus::Map {
                    self.back();
                }
            }
            Left => self.move_pane(false),
            Right => self.move_pane(true),
            Graph => {
                self.nav.flip_inspector = false;
                if let Some(lens) = self
                    .selected()
                    .and_then(|id| InterfaceLens::new(&self.graph, id))
                {
                    self.nav.interface_lens = Some(lens);
                    self.nav.scroll = 0;
                } else if let Some(module) =
                    self.selected().and_then(|id| self.graph.module_for(id))
                {
                    self.nav.graph_lens = Some(GraphLens::new(module));
                    self.nav.scroll = 0;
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
                self.nav.mode = if cmd == Depends {
                    Mode::DependsOn
                } else {
                    Mode::UsedBy
                };
                self.nav.middle = 0;
                self.nav.focus = Focus::Items;
                self.nav.scroll = 0;
                if let Some((_, landing)) = self.trail.last_mut() {
                    *landing = (self.nav.view, self.nav.scope, self.nav.focus);
                }
            }
            Overview => {
                self.nav.mode = Mode::Overview;
                self.nav.middle = 0;
                self.nav.scroll = 0;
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
}
fn open_editor(root: &Path, graph: &Graph, id: Id) -> Result<(), Box<dyn Error>> {
    for e in &graph.nodes()[id].evidence {
        if !graph.source_is_current(&e.path, &fs::read_to_string(root.join(&e.path))?) {
            return Err("Configuration changed; press r before opening an editor".into());
        }
    }
    let Some(loc) = &graph.nodes()[id].location else {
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum StartupMode {
    #[default]
    Map,
    Entries,
    Interfaces,
    Changes,
    Graph,
}
pub fn run(
    root: PathBuf,
    graph: Graph,
    elapsed: Duration,
    mode: StartupMode,
) -> Result<(), Box<dyn Error>> {
    let mut app = App::new(root, graph, elapsed);
    match mode {
        StartupMode::Graph => {
            if let Some(id) = graph_lens::initial_anchor(&app.graph) {
                app.jump(id);
                app.nav.graph_lens = Some(GraphLens::new(id));
            }
        }
        StartupMode::Changes => app.switch(View::Changes),
        StartupMode::Interfaces => app.switch(View::Interfaces),
        StartupMode::Entries => app.switch(View::Entrypoints),
        StartupMode::Map => app.load_changes(),
    }
    let mut term = terminal::Session::enter()?;
    loop {
        term.screen.draw(|f| app.draw(f))?;
        // Motion, release and other ignored events need no repaint.
        let action = loop {
            if let Some(action) = app.event(event::read()?, Instant::now()) {
                break action;
            }
        };
        match action {
            Action::Quit => return Ok(()),
            Action::Editor(id) => {
                // Restore the real shell while the editor owns the terminal.
                drop(term);
                if let Err(e) = open_editor(&app.root, &app.graph, id) {
                    app.status = e.to_string();
                }
                term = terminal::Session::enter()?;
            }
            Action::None => {}
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    #[test]
    fn refresh_identity_tracks_unique_symbols_not_line_offsets() {
        let mut old = Graph::new("demo".into());
        let id = old.add(
            Kind::Symbol,
            "main".into(),
            String::new(),
            Some(crate::model::Location {
                path: "main.rs".into(),
                line: 1,
                end_line: 2,
            }),
        );
        let identity = SelectionIdentity::of(&old.nodes()[id]);
        let mut new = Graph::new("demo".into());
        new.add(Kind::Symbol, "unrelated".into(), String::new(), None);
        let id = new.add(
            Kind::Symbol,
            "main".into(),
            String::new(),
            Some(crate::model::Location {
                path: "main.rs".into(),
                line: 10,
                end_line: 11,
            }),
        );
        assert_eq!(identity.resolve(&new).unwrap().id, id);
        new.add(
            Kind::Symbol,
            "main".into(),
            String::new(),
            Some(crate::model::Location {
                path: "main.rs".into(),
                line: 20,
                end_line: 21,
            }),
        );
        assert!(identity.resolve(&new).is_none());
    }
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
        g.set_site_role(handler, crate::model::SiteRole::Handler);
        g.set_site_role(caller, crate::model::SiteRole::Caller);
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
        assert!(a.nav.lens_source);
        assert_eq!(a.preview_target(), Some(caller));
        a.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert!(!a.nav.lens_source);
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
    fn wide_source_preview_expands_on_exploration_and_restores_on_back() {
        let mut graph = Graph::new("demo".into());
        let root = graph.add(Kind::Module, "app".into(), String::new(), None);
        let symbol = graph.add(Kind::Symbol, "implementation".into(), String::new(), None);
        graph.link(0, root, Relation::Contains);
        graph.link(root, symbol, Relation::Contains);
        let mut app = App::new(PathBuf::from("."), graph, Duration::ZERO);
        let mut term = Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
        let row = |t: &mut Terminal<ratatui::backend::TestBackend>, a: &App| {
            t.draw(|f| a.draw(f)).unwrap();
            t.backend().buffer().content()[360..480]
                .iter()
                .map(|c| c.symbol())
                .collect::<String>()
        };
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let overview = row(&mut term, &app);
        assert!(
            overview
                .chars()
                .skip(80)
                .collect::<String>()
                .contains("Map details")
        );
        app.key(key(KeyCode::Enter));
        // Selecting a symbol from the module opens the exploration list/preview.
        if app.nav.focus == Focus::Map {
            app.key(key(KeyCode::Enter));
        }
        assert_eq!(app.nav.focus, Focus::Items);
        let preview = row(&mut term, &app);
        assert!(
            preview
                .chars()
                .skip(40)
                .take(30)
                .collect::<String>()
                .contains("Source preview")
        );
        app.key(key(KeyCode::Enter));
        assert_eq!(app.nav.focus, Focus::Source);
        let full = row(&mut term, &app);
        assert!(
            full.chars()
                .take(30)
                .collect::<String>()
                .contains("Source preview")
        );
        app.key(key(KeyCode::Backspace));
        assert_eq!(app.nav.focus, Focus::Items);
        assert_eq!(row(&mut term, &app), preview);
        app.key(key(KeyCode::Char('1')));
        assert_eq!(row(&mut term, &app), overview);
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
        assert!(!app.nav.flip_inspector);
        assert!(screen(&mut term, &app).contains("cande / demo / apps"));
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.nav.focus, Focus::Items);
        assert!(screen(&mut term, &app).contains("implementation"));
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.nav.focus, Focus::Source);
        assert!(screen(&mut term, &app).contains("Source preview"));
        app.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(app.nav.focus, Focus::Items);
        app.key(key('1'));
        assert_eq!(app.nav.scope, 0);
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
        assert_eq!(app.nav.scope, 0);
        app.key(key(KeyCode::Char('h')));
        assert_eq!(app.left_id(), Some(a));
        app.key(key(KeyCode::Enter));
        assert_eq!(app.nav.scope, a);
        assert_eq!(app.left_id(), Some(child));
        app.key(key(KeyCode::Backspace));
        assert_eq!(app.nav.scope, 0);
        assert_eq!(app.left_id(), Some(a));
        // Even if a rectangle is omitted because of rounding, size-order
        // navigation can select it; arrows recover to a visible cell.
        *app.viewport.map_tiles.borrow_mut() = vec![(a, Rect::new(0, 0, 1, 1))];
        app.key(key(KeyCode::Tab));
        assert_eq!(app.left_id(), Some(b));
        app.key(key(KeyCode::Left));
        assert_eq!(app.left_id(), Some(a));
        assert!(matches!(app.key(key(KeyCode::Esc)), Action::None));
        assert!(matches!(app.key(key(KeyCode::Char('q'))), Action::Quit));
    }
    fn mouse_map_fixture() -> (App, Id, Id, Id) {
        let mut graph = Graph::new("demo".into());
        let a = graph.add(Kind::Module, "alpha".into(), String::new(), None);
        let b = graph.add(Kind::Module, "beta".into(), String::new(), None);
        let child = graph.add(Kind::Module, "child".into(), String::new(), None);
        graph.link(0, a, Relation::Contains);
        graph.link(0, b, Relation::Contains);
        graph.link(b, child, Relation::Contains);
        (
            App::new(PathBuf::from("."), graph, Duration::ZERO),
            a,
            b,
            child,
        )
    }

    fn tile_click(app: &App, id: Id) -> MouseEvent {
        let rect = app
            .viewport
            .map_tiles
            .borrow()
            .iter()
            .find(|(n, _)| *n == id)
            .unwrap()
            .1;
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect.x + rect.width / 2,
            row: rect.y + rect.height / 2,
            modifiers: KeyModifiers::NONE,
        }
    }

    #[test]
    fn map_click_selects_and_double_click_uses_enter_navigation() {
        let (mut app, a, b, child) = mouse_map_fixture();
        let mut term = Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        assert_eq!(app.left_id(), Some(a));
        let click = tile_click(&app, b);
        let now = Instant::now();
        assert!(matches!(
            app.event(Event::Mouse(click), now),
            Some(Action::None)
        ));
        assert_eq!(app.left_id(), Some(b));
        assert_eq!(app.nav.scope, 0);
        let release = MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            ..click
        };
        assert!(app.event(Event::Mouse(release), now).is_none());
        term.draw(|f| app.draw(f)).unwrap();
        assert!(app.mouse(click, now + Duration::from_millis(100)));
        assert_eq!(app.nav.scope, b);
        assert_eq!(app.left_id(), Some(child));
        assert!(app.last_map_click.is_none());
        app.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(app.nav.scope, 0);
        assert_eq!(app.left_id(), Some(b));

        // Single click and Enter still use the same open action.
        term.draw(|f| app.draw(f)).unwrap();
        assert!(app.mouse(tile_click(&app, b), now + Duration::from_secs(1)));
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.nav.scope, b);
    }

    #[test]
    fn map_mouse_ignores_hidden_tiles_overlays_and_non_tile_input() {
        let (mut app, a, b, _) = mouse_map_fixture();
        let mut term = Terminal::new(ratatui::backend::TestBackend::new(60, 20)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let now = Instant::now();
        let click = tile_click(&app, b);
        let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
        for toggle in [KeyCode::Char('i'), KeyCode::Char('/'), KeyCode::F(1)] {
            app.key(key(toggle));
            term.draw(|f| app.draw(f)).unwrap();
            assert!(!app.viewport.map_visible.get());
            assert!(!app.mouse(click, now));
            assert_eq!(app.left_id(), Some(a));
            assert_eq!(app.nav.scope, 0);
            app.key(key(if toggle == KeyCode::Char('i') {
                toggle
            } else {
                KeyCode::Esc
            }));
            term.draw(|f| app.draw(f)).unwrap();
            assert!(app.viewport.map_visible.get());
        }
        let outside = MouseEvent {
            column: 0,
            row: 3,
            ..click
        };
        assert!(!app.mouse(outside, now));
        for kind in [
            MouseEventKind::Down(MouseButton::Right),
            MouseEventKind::Moved,
            MouseEventKind::ScrollDown,
        ] {
            assert!(!app.mouse(MouseEvent { kind, ..click }, now));
        }
        assert!(!app.mouse(
            MouseEvent {
                modifiers: KeyModifiers::CONTROL,
                ..click
            },
            now
        ));
        assert_eq!(app.left_id(), Some(a));
        app.key(key(KeyCode::Char('2')));
        term.draw(|f| app.draw(f)).unwrap();
        assert!(!app.mouse(click, now));
        app.key(key(KeyCode::Char('1')));
        term.draw(|f| app.draw(f)).unwrap();
        let click = tile_click(&app, b);
        assert!(app.mouse(click, now));
        assert_eq!(app.left_id(), Some(b));
    }

    #[test]
    fn double_click_requires_same_tile_and_uninterrupted_geometry() {
        let (mut app, a, b, _) = mouse_map_fixture();
        let mut term = Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let first = tile_click(&app, a);
        let second = tile_click(&app, b);
        let now = Instant::now();
        assert!(app.mouse(first, now));
        assert!(app.mouse(second, now + Duration::from_millis(100)));
        assert_eq!(app.nav.scope, 0);
        assert_eq!(app.left_id(), Some(b));
        assert!(app.mouse(second, now + Duration::from_millis(501)));
        assert_eq!(app.nav.scope, 0); // outside the double-click interval
        assert!(app.event(Event::Resize(80, 24), now).is_some());
        assert!(!app.mouse(second, now + Duration::from_millis(550)));
        term.draw(|f| app.draw(f)).unwrap();
        assert!(app.mouse(second, now + Duration::from_millis(600)));
        assert_eq!(app.nav.scope, 0); // resize reset even with identical geometry
        assert!(!app.mouse(
            MouseEvent {
                kind: MouseEventKind::Drag(MouseButton::Left),
                ..second
            },
            now
        ));
        assert!(app.mouse(second, now + Duration::from_millis(650)));
        assert_eq!(app.nav.scope, 0);
        app.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(app.mouse(second, now + Duration::from_millis(700)));
        assert_eq!(app.nav.scope, 0);
        // A distant click within a large tile is still a separate selection.
        let rect = app
            .viewport
            .map_tiles
            .borrow()
            .iter()
            .find(|(n, _)| *n == b)
            .unwrap()
            .1;
        let far = MouseEvent {
            column: rect.x,
            row: rect.y,
            ..second
        };
        assert!(far.column.abs_diff(second.column) > 1 || far.row.abs_diff(second.row) > 1);
        assert!(app.mouse(far, now + Duration::from_millis(750)));
        assert_eq!(app.nav.scope, 0);
        assert!(app.mouse(far, now + Duration::from_millis(800)));
        assert_eq!(app.nav.scope, b);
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
        assert!(a.nav.view == View::Structure);
        assert!(a.nav.graph_lens.is_none());
        a.key(key(KeyCode::Char(']')));
        assert!(a.nav.view == View::Entrypoints);
        a.key(key(KeyCode::Char('[')));
        assert!(a.nav.view == View::Structure);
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
        assert_eq!(a.nav.left, 0);
        a.key(key(KeyCode::Tab));
        assert_eq!(a.nav.left, 1);
        a.key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert_eq!(a.nav.left, 0);
        a.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT));
        assert_eq!(a.nav.left, 39);
        a.key(key(KeyCode::Home));
        assert_eq!(a.nav.left, 0);
        a.key(key(KeyCode::PageDown));
        assert_eq!(a.nav.left, usize::from(a.viewport.page_rows.get()));
        a.key(key(KeyCode::End));
        assert_eq!(a.nav.left, 39);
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
        assert_eq!(
            a.help_scroll,
            a.viewport.help_page.get().min(a.viewport.help_max.get())
        );
        a.key(key(KeyCode::End));
        assert_eq!(a.help_scroll, a.viewport.help_max.get());
        a.key(key(KeyCode::Esc));
        assert!(!a.help_open);
        assert_eq!(a.nav.left, 39);
        // Wrapped source uses the real viewport, never a fixed five-line step.
        let lines = vec![Line::raw("a long line ".repeat(10)); 20];
        a.nav.focus = Focus::Source;
        let area = Rect::new(0, 0, 30, 12);
        assert_eq!(a.scroll_viewport(&lines, area), 0);
        assert!(a.viewport.scroll_max.get() > 20);
        a.key(key(KeyCode::PageDown));
        assert_eq!(a.nav.scroll, 10);
        a.key(key(KeyCode::End));
        assert_eq!(a.nav.scroll, a.viewport.scroll_max.get());
        a.key(key(KeyCode::Down));
        assert_eq!(a.nav.scroll, a.viewport.scroll_max.get());
        a.key(key(KeyCode::Home));
        assert_eq!(a.nav.scroll, 0);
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
        assert!(a.nav.view == View::Structure);
        assert_eq!(a.left_id(), Some(module));
        a.key(key(KeyCode::Backspace));
        assert!(a.nav.view == View::Entrypoints);
        assert_eq!(a.left_id(), Some(group));
    }
}
