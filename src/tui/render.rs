//! Presentation of the current application state and measured viewport.
use super::*;

impl App {
    pub(super) fn preview_target(&self) -> Option<Id> {
        if let Some(lens) = &self.nav.graph_lens {
            return lens.selected_module(&self.graph);
        }
        if let Some(lens) = &self.nav.interface_lens {
            return lens.selected(&self.graph);
        }
        let id = self.selected()?;
        if self.nav.view == View::Changes && self.graph.nodes[id].kind == Kind::Interface {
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
    pub(super) fn preview(&self) -> Vec<Line<'static>> {
        let Some(id) = self.preview_target() else {
            if let Some(lens) = &self.nav.graph_lens {
                return vec![Line::raw(
                    lens.group_detail(&self.graph)
                        .unwrap_or_else(|| "No dependency in this direction".into()),
                )];
            }
            if self.nav.interface_lens.is_some() {
                return vec![Line::raw("No static evidence on this side.")];
            }
            if self.nav.view == View::Changes {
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
        let map_preview = self.nav.interface_lens.is_some() && self.nav.graph_lens.is_none();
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
            .nav
            .interface_lens
            .as_ref()
            .filter(|_| self.nav.graph_lens.is_none())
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
        } else if self.nav.view == View::Changes && self.nav.graph_lens.is_none() {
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
            let ranges = if self.nav.view == View::Changes && self.nav.graph_lens.is_none() {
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
    pub(super) fn active_changes(&self) -> Option<&ChangeLens> {
        if self.nav.view != View::Changes {
            return None;
        }
        self.changes.as_ref()?.as_ref().ok()
    }
    pub(super) fn change_summary(&self) -> String {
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
    pub(super) fn at_product_overview(&self) -> bool {
        self.nav.view == View::Structure
            && self.nav.focus == Focus::Map
            && self.nav.mode == Mode::Overview
    }
    pub(super) fn product_overview(&self) -> Vec<Line<'static>> {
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
            let total = self.product_map.metric(self.nav.scope).lines;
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
            self.viewport
                .search_page
                .set(area.height.saturating_sub(2).max(1));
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
    pub(super) fn breadcrumb(&self) -> String {
        let mut path = Vec::new();
        let mut scope = self.nav.scope;
        while scope != 0 && path.len() < 64 {
            path.push(self.graph.nodes[scope].name.clone());
            scope = match self.nav.view {
                View::Structure => self.graph.module_parent(scope),
                View::Entrypoints => self.graph.entry_parent(scope),
                View::Interfaces => self.graph.interface_parent(scope),
                View::Changes => 0,
            };
        }
        path.reverse();
        path.insert(0, self.graph.nodes[0].name.clone());
        if self.nav.focus != Focus::Map
            && let Some(id) = self.left_id()
        {
            path.push(self.graph.nodes[id].name.clone());
        }
        if self.nav.focus == Focus::Source
            && self.nav.detail_from_middle
            && let Some(id) = self.selected()
        {
            path.push(self.graph.nodes[id].name.clone());
        }
        format!("cande / {}", path.join(" / "))
    }
    pub(super) fn scroll_viewport(&self, lines: &[Line<'static>], area: Rect) -> u16 {
        let page = area.height.saturating_sub(2).max(1);
        let width = area.width.saturating_sub(2);
        // Use the same wrapping algorithm as the widget, including wide characters.
        let count = Paragraph::new(lines.to_vec())
            .wrap(Wrap { trim: false })
            .line_count(width);
        let max = count
            .saturating_sub(usize::from(page))
            .min(usize::from(u16::MAX)) as u16;
        self.viewport.scroll_page.set(page);
        self.viewport.scroll_max.set(max);
        self.nav.scroll.min(max)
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
        self.viewport.help_page.set(page);
        self.viewport.help_max.set(max);
        frame.render_widget(ratatui::widgets::Clear, area);
        frame.render_widget(
            paragraph
                .block(border("Keyboard help", true))
                .scroll((self.help_scroll.min(max), 0)),
            area,
        );
    }
    pub(super) fn footer(&self, inspector_hint: &str) -> String {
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
        if self.nav.lens_source
            || self.nav.focus == Focus::Source
                && self.nav.graph_lens.is_none()
                && self.nav.interface_lens.is_none()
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
    pub(super) fn draw(&self, frame: &mut Frame) {
        let bounds = frame.area();
        let sections = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),
                Constraint::Min(1),
                Constraint::Length(3),
            ])
            .split(bounds);
        let in_graph = self.nav.graph_lens.is_some() || self.nav.interface_lens.is_some();
        let focus_label = if self.nav.lens_source {
            "Source evidence"
        } else if self.nav.graph_lens.is_some() {
            "Static imports · one hop"
        } else if self.nav.interface_lens.is_some() {
            "Static IF evidence · EDIT=overlap · LINK=related"
        } else if self.at_product_overview() {
            "Treemap · area=lines · color=edits"
        } else if self.nav.focus == Focus::Source {
            "Source evidence"
        } else if self.nav.focus == Focus::Items {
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
            let active = self.nav.view == view;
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
        } else if self.nav.view == View::Changes && !in_graph {
            self.change_summary()
        } else if self.at_product_overview() {
            let name = self
                .left_id()
                .map_or("—", |id| self.graph.nodes[id].name.as_str());
            format!(
                "{name} selected · {} total lines · area=lines · color=edits · {:.0?}",
                self.product_map.metric(self.nav.scope).lines,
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
        let workspace = Workspace::new(body, self.nav.flip_inspector, in_graph);
        self.viewport.inspector_only.set(
            workspace.main.is_none() && self.nav.focus != Focus::Source && !self.nav.lens_source,
        );
        self.viewport.page_rows.set(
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
        if self.nav.lens_source && in_graph {
            self.draw_preview(frame, body, true);
        } else if let Some(lens) = &self.nav.graph_lens {
            let preview = self.preview();
            let scroll = workspace
                .inspector
                .map_or(0, |area| self.scroll_viewport(&preview, area));
            lens.draw(frame, workspace, &self.graph, preview, scroll);
        } else if let Some(lens) = &self.nav.interface_lens {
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
            let tiles = self.product_map.visible_tiles(area, &ids);
            if let Some(area) = workspace.main {
                self.product_map.draw(
                    frame,
                    area,
                    &self.graph,
                    &tiles,
                    self.left_id(),
                    if self.nav.scope == 0 {
                        "Product map"
                    } else {
                        "Module map"
                    },
                );
            }
            *self.viewport.map_tiles.borrow_mut() = tiles;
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
        } else if self.nav.focus == Focus::Source {
            self.draw_preview(frame, body, true);
        } else {
            let left_title = match self.nav.view {
                View::Changes => "Changed interfaces",
                View::Interfaces if self.nav.scope == 0 => "Interface protocols",
                View::Entrypoints if self.nav.scope == 0 => "Entry categories",
                View::Structure if self.nav.scope == 0 => "Modules",
                _ => self.graph.nodes[self.nav.scope].name.as_str(),
            };
            let related_title = match self.nav.mode {
                Mode::DependsOn => "Depends on",
                Mode::UsedBy => "Used by",
                Mode::Overview => match self.nav.view {
                    View::Entrypoints => "Entries & imports",
                    View::Changes => "Changed evidence",
                    View::Interfaces => "Interface evidence",
                    View::Structure => "Symbols & imports",
                },
            };
            if self.nav.focus == Focus::Map {
                if let Some(area) = workspace.main {
                    self.list(
                        frame,
                        area,
                        left_title,
                        self.left_nodes(),
                        self.nav.left,
                        true,
                    );
                }
                if let Some(area) = workspace.inspector {
                    self.list(
                        frame,
                        area,
                        related_title,
                        self.middle_nodes(),
                        self.nav.middle,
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
                        self.nav.middle,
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
