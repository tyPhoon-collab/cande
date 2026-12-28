//! Static interface declarations and call sites. Providers emit common
//! records with source locations, never execute code or query a live server.
mod electron;
mod mcp;
use super::{Language, value};
use crate::model::{Graph, Id, InterfaceInfo, Kind, Location, Relation, SiteRole};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use tree_sitter::Node;

#[derive(Clone, Debug)]
struct Site {
    role: SiteRole,
    name: String,
    location: Location,
    detail: String,
    input: Option<String>,
    output: Option<String>,
    generic: Option<(String, String)>,
}
impl Site {
    fn new(
        role: SiteRole,
        name: impl Into<String>,
        n: Node<'_>,
        path: &Path,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            role,
            name: name.into(),
            location: Location {
                path: path.to_string_lossy().into_owned(),
                line: n.start_position().row + 1,
                end_line: n.end_position().row + 1,
            },
            detail: detail.into(),
            input: None,
            output: None,
            generic: None,
        }
    }
}
#[derive(Clone, Debug)]
struct Record {
    protocol: &'static str,
    endpoint: String,
    title: String,
    detail: String,
    input: Option<String>,
    output: Option<String>,
    confidence: String,
    sites: Vec<Site>,
}
#[derive(Default, Debug)]
pub(super) struct Facts {
    electron: electron::Facts,
    mcp: Vec<Record>,
}
fn children(n: Node<'_>) -> Vec<Node<'_>> {
    n.named_children(&mut n.walk()).collect()
}
fn walk(root: Node<'_>) -> Vec<Node<'_>> {
    let mut stack = vec![root];
    let mut out = Vec::new();
    while let Some(n) = stack.pop() {
        out.push(n);
        stack.extend(children(n).into_iter().rev());
    }
    out
}
fn literal(raw: &str) -> Option<String> {
    if raw.starts_with('"') {
        serde_json::from_str::<String>(raw).ok()
    } else if raw.starts_with('\'') && raw.ends_with('\'') && raw.len() >= 2 && !raw.contains('\\')
    {
        Some(raw[1..raw.len() - 1].into())
    } else if raw.starts_with('r') {
        let first = raw.find('"')?;
        let last = raw.rfind('"')?;
        (last > first).then(|| raw[first + 1..last].into())
    } else {
        None
    }
}
pub(super) fn collect(language: Language, root: Node<'_>, src: &str, path: &Path) -> Facts {
    if language.is_ecma() {
        Facts {
            electron: electron::collect(root, src, path),
            ..Facts::default()
        }
    } else if language == Language::Rust {
        Facts {
            mcp: mcp::collect(root, src, path),
            ..Facts::default()
        }
    } else {
        Facts::default()
    }
}
pub(super) fn index(
    root: &Path,
    files: BTreeMap<PathBuf, Facts>,
    modules: &BTreeMap<PathBuf, Id>,
    graph: &mut Graph,
) {
    let mut records: Vec<_> = files.values().flat_map(|f| f.mcp.iter().cloned()).collect();
    records.extend(electron::records(root, &files, modules, graph));
    records.sort_by_key(|r| {
        (
            r.protocol,
            r.title.clone(),
            r.sites
                .first()
                .map(|s| (s.location.path.clone(), s.location.line)),
        )
    });
    let mut groups = BTreeMap::new();
    for r in records {
        let group = *groups.entry(r.protocol).or_insert_with(|| {
            let id = graph.add(
                Kind::InterfaceGroup,
                r.protocol.into(),
                "Static interface candidates with source evidence".into(),
                None,
            );
            graph.link(0, id, Relation::Contains);
            id
        });
        let mut detail = format!("{}\n{}", r.confidence, r.detail);
        if let Some(i) = &r.input {
            detail.push_str(&format!("\nInput signature: {i}"));
        }
        if let Some(o) = &r.output {
            detail.push_str(&format!("\nReturn signature: {o}"));
        }
        let loc = r.sites.first().map(|s| s.location.clone());
        let id = graph.add(Kind::Interface, r.title, detail, loc);
        graph.set_interface_info(
            id,
            InterfaceInfo {
                protocol: r.protocol.into(),
                endpoint: r.endpoint,
                input: r.input,
                output: r.output,
                confidence: r.confidence,
            },
        );
        graph.link(group, id, Relation::Contains);
        for s in r.sites {
            let module = modules.get(Path::new(&s.location.path)).copied();
            let title = format!(
                "{} · {} · {}",
                s.role.label(),
                s.name,
                Path::new(&s.location.path)
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
            );
            let site = graph.add(Kind::InterfaceSite, title, s.detail, Some(s.location));
            graph.set_site_role(site, s.role);
            graph.link(id, site, Relation::Contains);
            if let Some(module) = module {
                graph.link(site, module, Relation::DefinedIn);
            }
        }
    }
}
