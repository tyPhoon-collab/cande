//! Source preview. Re-read on each preview to protect freshness, but read
//! and hash each distinct evidence file at most once within that preview.
use super::*;
use std::collections::BTreeMap;

struct PreviewSource {
    text: String,
    current: bool,
}
struct PreviewSources<'a> {
    root: &'a Path,
    graph: &'a Graph,
    files: BTreeMap<String, Result<PreviewSource, String>>,
}
impl<'a> PreviewSources<'a> {
    fn new(root: &'a Path, graph: &'a Graph) -> Self {
        Self {
            root,
            graph,
            files: BTreeMap::new(),
        }
    }
    fn read(&mut self, path: &str) -> Result<&PreviewSource, &str> {
        self.files
            .entry(path.to_owned())
            .or_insert_with(|| {
                let text = fs::read_to_string(self.root.join(path)).map_err(|e| e.to_string())?;
                let current = self.graph.source_is_current(path, &text);
                Ok(PreviewSource { text, current })
            })
            .as_ref()
            .map_err(String::as_str)
    }
}

impl App {
    pub(super) fn preview_target(&self) -> Option<Id> {
        if let Some(lens) = &self.nav.graph_lens {
            return lens.selected_module(&self.graph);
        }
        if let Some(lens) = &self.nav.interface_lens {
            return lens.selected(&self.graph);
        }
        let id = self.selected()?;
        if self.nav.view == View::Changes && self.graph.nodes()[id].kind == Kind::Interface {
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
        let node = &self.graph.nodes()[id];
        let mut sources = PreviewSources::new(&self.root, &self.graph);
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
                    self.graph.nodes()[entry].name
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
                if !sources.read(&e.path).is_ok_and(|src| src.current) {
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
            match sources.read(&loc.path) {
                Ok(src) if src.current => {
                    let revision = self.graph.source_revisions[&loc.path];
                    lines.extend(self.preview_cache.borrow_mut().render(
                        &loc.path,
                        revision,
                        &src.text,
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
}
