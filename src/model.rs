use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub type Id = usize;

pub const LAUNCH_GROUP_LABEL: &str = "1 Launch";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Kind {
    Product,
    Module,
    File,
    Symbol,
    Entrypoint,
    EntryGroup,
    InterfaceGroup,
    Interface,
    InterfaceSite,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Location {
    pub path: String,
    pub line: usize,
    pub end_line: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Evidence {
    pub path: String,
    pub line: Option<usize>,
    pub field: String,
    pub value: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct InterfaceInfo {
    pub protocol: String,
    pub endpoint: String,
    pub input: Option<String>,
    pub output: Option<String>,
    pub confidence: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct Node {
    pub id: Id,
    pub kind: Kind,
    pub name: String,
    pub detail: String,
    pub location: Option<Location>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<Evidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface: Option<InterfaceInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_role: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Relation {
    Contains,
    Imports,
    Exposes,
    DefinedIn,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Edge {
    pub from: Id,
    pub to: Id,
    pub relation: Relation,
}

#[derive(Clone, Debug, Serialize)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub edges: BTreeSet<Edge>,
    pub warnings: Vec<String>,
    pub source_revisions: BTreeMap<String, u64>,
}
pub fn source_revision(source: &str) -> u64 {
    // FNV-1a: deterministic freshness hint, not a security checksum.
    source.bytes().fold(14695981039346656037u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(1099511628211)
    })
}
impl Graph {
    pub fn source_is_current(&self, path: &str, source: &str) -> bool {
        self.source_revisions
            .get(path)
            .is_some_and(|&r| r == source_revision(source))
    }
    pub fn new(name: String) -> Self {
        let mut g = Self {
            nodes: Vec::new(),
            edges: BTreeSet::new(),
            warnings: Vec::new(),
            source_revisions: BTreeMap::new(),
        };
        g.add(Kind::Product, name, String::new(), None);
        g
    }
    pub fn add(
        &mut self,
        kind: Kind,
        name: String,
        detail: String,
        location: Option<Location>,
    ) -> Id {
        let id = self.nodes.len();
        self.nodes.push(Node {
            id,
            kind,
            name,
            detail,
            location,
            evidence: Vec::new(),
            interface: None,
            site_role: None,
        });
        id
    }
    pub fn link(&mut self, from: Id, to: Id, relation: Relation) {
        if from != to {
            self.edges.insert(Edge { from, to, relation });
        }
    }
    pub fn of_kind(&self, kind: Kind) -> Vec<Id> {
        self.nodes
            .iter()
            .filter(|n| n.kind == kind)
            .map(|n| n.id)
            .collect()
    }
    pub fn outgoing(&self, id: Id, relation: Relation) -> Vec<Id> {
        self.edges
            .iter()
            .filter(|e| e.from == id && e.relation == relation)
            .map(|e| e.to)
            .collect()
    }
    pub fn incoming(&self, id: Id, relation: Relation) -> Vec<Id> {
        self.edges
            .iter()
            .filter(|e| e.to == id && e.relation == relation)
            .map(|e| e.from)
            .collect()
    }
    pub fn reachable(&self, root: Id) -> Vec<Id> {
        let mut seen = BTreeSet::from([root]);
        let mut queue = VecDeque::from([root]);
        let mut result = Vec::new();
        while let Some(id) = queue.pop_front() {
            for next in self.outgoing(id, Relation::Imports) {
                if seen.insert(next) {
                    result.push(next);
                    queue.push_back(next);
                }
            }
        }
        result
    }
    pub fn entry_children(&self, id: Id) -> Vec<Id> {
        let mut ids: Vec<_> = self
            .outgoing(id, Relation::Contains)
            .into_iter()
            .filter(|&i| matches!(self.nodes[i].kind, Kind::EntryGroup | Kind::Entrypoint))
            .collect();
        ids.sort_by_key(|&i| (self.nodes[i].evidence.is_empty(), &self.nodes[i].name, i));
        ids
    }
    pub fn entry_parent(&self, id: Id) -> Id {
        self.incoming(id, Relation::Contains)
            .into_iter()
            .find(|&i| self.nodes[i].kind == Kind::EntryGroup)
            .unwrap_or(0)
    }
    pub fn interface_children(&self, id: Id) -> Vec<Id> {
        let mut ids: Vec<_> = self
            .outgoing(id, Relation::Contains)
            .into_iter()
            .filter(|&i| {
                matches!(
                    self.nodes[i].kind,
                    Kind::InterfaceGroup | Kind::Interface | Kind::InterfaceSite
                )
            })
            .collect();
        ids.sort_by_key(|&i| {
            let n = &self.nodes[i];
            let rank = match n.site_role.as_deref() {
                Some("handler" | "binding") => 0,
                Some("contract") => 1,
                Some("declare" | "expose") => 2,
                Some("listener") => 3,
                Some(_) => 4,
                None => 0,
            };
            (rank, &n.name, i)
        });
        ids
    }
    pub fn interface_parent(&self, id: Id) -> Id {
        self.incoming(id, Relation::Contains)
            .into_iter()
            .find(|&i| matches!(self.nodes[i].kind, Kind::InterfaceGroup | Kind::Interface))
            .unwrap_or(0)
    }
    pub fn child_modules(&self, id: Id) -> Vec<Id> {
        self.outgoing(id, Relation::Contains)
            .into_iter()
            .filter(|&n| self.nodes[n].kind == Kind::Module)
            .collect()
    }
    pub fn module_parent(&self, id: Id) -> Id {
        self.incoming(id, Relation::Contains)
            .into_iter()
            .find(|&n| matches!(self.nodes[n].kind, Kind::Product | Kind::Module))
            .unwrap_or(0)
    }
    pub fn module_for(&self, id: Id) -> Option<Id> {
        if self.nodes[id].kind == Kind::Module {
            return Some(id);
        }
        if self.nodes[id].kind == Kind::Entrypoint {
            return self
                .outgoing(id, Relation::Exposes)
                .first()
                .and_then(|id| self.module_for(*id));
        }
        if self.nodes[id].kind == Kind::InterfaceSite {
            return self
                .outgoing(id, Relation::DefinedIn)
                .into_iter()
                .find(|&i| self.nodes[i].kind == Kind::Module);
        }
        self.incoming(id, Relation::Contains)
            .into_iter()
            .find(|&i| self.nodes[i].kind == Kind::Module)
    }
    pub fn search(&self, query: &str) -> Vec<Id> {
        let needle = query.to_lowercase();
        let mut hits: Vec<_> = self
            .nodes
            .iter()
            .filter(|n| {
                matches!(
                    n.kind,
                    Kind::Module | Kind::Symbol | Kind::Entrypoint | Kind::Interface
                )
            })
            .filter_map(|n| {
                let hay = n.name.to_lowercase();
                let rank = if hay == needle {
                    0
                } else if hay.starts_with(&needle) {
                    1
                } else if hay.contains(&needle) {
                    2
                } else {
                    let mut chars = hay.chars();
                    if needle.chars().all(|c| chars.any(|h| h == c)) {
                        3
                    } else {
                        return None;
                    }
                };
                Some((rank, hay, n.id))
            })
            .collect();
        hits.sort();
        hits.into_iter().map(|(_, _, id)| id).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detects_same_length_source_edits() {
        let mut g = Graph::new("demo".into());
        g.source_revisions
            .insert("a.rs".into(), source_revision("fn a() {}"));
        assert!(g.source_is_current("a.rs", "fn a() {}"));
        assert!(!g.source_is_current("a.rs", "fn b() {}"));
    }
    #[test]
    fn reachability_deduplicates_cycles() {
        let mut g = Graph::new("example".into());
        let a = g.add(Kind::Module, "alpha".into(), String::new(), None);
        let b = g.add(Kind::Module, "beta".into(), String::new(), None);
        g.link(a, b, Relation::Imports);
        g.link(b, a, Relation::Imports);
        assert_eq!(g.reachable(a), vec![b]);
        assert_eq!(g.search("ap"), vec![a]);
    }
}
