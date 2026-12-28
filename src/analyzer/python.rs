use super::{Analysis, Definition, EntryClass, Import, value};
use crate::model::{Graph, Id, Kind, Relation};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};
use tree_sitter::Node;

fn declaration(n: Node<'_>) -> Node<'_> {
    n.parent()
        .filter(|p| p.kind() == "decorated_definition")
        .unwrap_or(n)
}

fn module_level(n: Node<'_>) -> bool {
    declaration(n)
        .parent()
        .is_some_and(|p| p.kind() == "module")
}

fn docstring(n: Node<'_>, source: &str) -> Option<String> {
    let body = n.child_by_field_name("body")?;
    let first = body
        .named_children(&mut body.walk())
        .find(|x| x.kind() != "comment")?;
    if first.kind() != "expression_statement" {
        return None;
    }
    let text = first.named_child(0)?;
    (text.kind() == "string").then(|| value(text, source).to_owned())
}

fn import_name(n: Node<'_>, source: &str) -> String {
    value(n.child_by_field_name("name").unwrap_or(n), source).to_owned()
}

fn is_main_guard(n: Node<'_>, source: &str) -> bool {
    if n.kind() != "if_statement" || !module_level(n) {
        return false;
    }
    let Some(c) = n.child_by_field_name("condition") else {
        return false;
    };
    if c.kind() != "comparison_operator"
        || c.child_by_field_name("operators")
            .is_none_or(|x| value(x, source) != "==")
    {
        return false;
    }
    let operands: Vec<_> = c.named_children(&mut c.walk()).collect();
    let [left, right] = operands.as_slice() else {
        return false;
    };
    let is_name = |x| value(x, source) == "__name__";
    let is_main = |x: Node<'_>| {
        x.kind() == "string" && matches!(value(x, source), "'__main__'" | "\"__main__\"")
    };
    (is_name(*left) && is_main(*right)) || (is_name(*right) && is_main(*left))
}

pub(super) fn analyze(root: Node<'_>, source: &str, path: &Path) -> Analysis {
    let mut result = Analysis {
        syntax_error: root.has_error(),
        ..Default::default()
    };
    let mut stack = vec![root];
    let mut guard = false;
    while let Some(n) = stack.pop() {
        match n.kind() {
            "import_statement" => {
                for item in n.children_by_field_name("name", &mut n.walk()) {
                    result.imports.push(Import::Python {
                        module: import_name(item, source),
                        member: None,
                    });
                }
            }
            "import_from_statement" => {
                if let Some(m) = n.child_by_field_name("module_name") {
                    let module = value(m, source).to_owned();
                    let names: Vec<_> = n.children_by_field_name("name", &mut n.walk()).collect();
                    if names.is_empty() {
                        result.imports.push(Import::Python {
                            module,
                            member: None,
                        });
                    } else {
                        for item in names {
                            result.imports.push(Import::Python {
                                module: module.clone(),
                                member: Some(import_name(item, source)),
                            });
                        }
                    }
                }
            }
            "class_definition" | "function_definition" => {
                if let Some(name) = n.child_by_field_name("name") {
                    let name = value(name, source).to_owned();
                    let decl = declaration(n);
                    let class = EntryClass::for_kind(n.kind());
                    let entry = (module_level(n) && !name.starts_with('_')).then_some(class);
                    let detail = if let Some(doc) = docstring(n, source) {
                        format!("{}\n{doc}", n.kind())
                    } else {
                        n.kind().into()
                    };
                    result.definitions.push(Definition {
                        qualified_class: None,
                        kind: super::SymbolKind::Other,
                        name,
                        detail,
                        entry,
                        line: decl.start_position().row + 1,
                        end_line: n.end_position().row + 1,
                    });
                }
            }
            "assignment"
                if n.parent()
                    .is_some_and(|p| p.kind() == "expression_statement" && module_level(p)) =>
            {
                if let Some(left) = n
                    .child_by_field_name("left")
                    .filter(|x| x.kind() == "identifier")
                {
                    let name = value(left, source).to_owned();
                    let entry = (!name.starts_with('_')).then_some(EntryClass::Value);
                    result.definitions.push(Definition {
                        qualified_class: None,
                        kind: super::SymbolKind::Other,
                        name,
                        detail: "module assignment".into(),
                        entry,
                        line: n.start_position().row + 1,
                        end_line: n.end_position().row + 1,
                    });
                }
            }
            "if_statement" if is_main_guard(n, source) => {
                guard = true;
                result.definitions.push(Definition {
                    qualified_class: None,
                    kind: super::SymbolKind::Other,
                    name: "__main__ guard".into(),
                    detail: "Python direct-execution guard".into(),
                    entry: Some(EntryClass::Launch),
                    line: n.start_position().row + 1,
                    end_line: n.end_position().row + 1,
                });
            }
            _ => {}
        }
        let children: Vec<_> = n.named_children(&mut n.walk()).collect();
        stack.extend(children.into_iter().rev());
    }
    if !guard && path.file_name().is_some_and(|x| x == "__main__.py") {
        result.definitions.insert(
            0,
            Definition {
                qualified_class: None,
                kind: super::SymbolKind::Other,
                name: "__main__ module".into(),
                detail: "Python package execution candidate".into(),
                entry: Some(EntryClass::Launch),
                line: 1,
                end_line: source.lines().count().max(1),
            },
        );
    }
    result
}

fn append_dotted(path: &mut PathBuf, dotted: &str) -> Option<()> {
    if dotted.is_empty() {
        return Some(());
    }
    for part in dotted.split('.') {
        if part.is_empty() || !part.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        path.push(part);
    }
    Some(())
}
fn candidates(bases: &[PathBuf], modules: &BTreeMap<PathBuf, Id>) -> BTreeSet<Id> {
    bases
        .iter()
        .flat_map(|base| {
            let mut paths = vec![base.join("__init__.py")];
            if base.file_name().is_some() {
                paths.push(base.with_extension("py"));
            }
            paths.into_iter().filter_map(|p| modules.get(&p).copied())
        })
        .collect()
}
fn one(ids: &BTreeSet<Id>) -> Option<Id> {
    (ids.len() == 1).then(|| *ids.first().unwrap())
}

/// Conservative local source candidates; no sys.path, namespace or runtime import emulation.
pub(super) fn resolve(
    path: &Path,
    module: &str,
    member: Option<&str>,
    modules: &BTreeMap<PathBuf, Id>,
    graph: &Graph,
) -> Option<Id> {
    let dots = module.bytes().take_while(|&b| b == b'.').count();
    let mut bases = if dots > 0 {
        let mut base = path.parent()?.to_owned();
        for _ in 1..dots {
            if !base.pop() {
                return None;
            }
        }
        vec![base]
    } else {
        vec![PathBuf::new(), PathBuf::from("src")]
    };
    for base in &mut bases {
        append_dotted(base, &module[dots..])?;
    }
    let base_ids = candidates(&bases, modules);
    if base_ids.len() > 1 {
        return None;
    }
    let base_id = one(&base_ids);
    if let Some(name) = member {
        // A package may expose a symbol or a submodule. Prefer a known
        // symbol, otherwise a uniquely identified local child is a candidate.
        if let Some(id) = base_id {
            let node = &graph.nodes[id];
            let is_package = node.location.as_ref().is_some_and(|l| {
                Path::new(&l.path)
                    .file_name()
                    .is_some_and(|x| x == "__init__.py")
            });
            if !is_package
                || graph
                    .outgoing(id, Relation::Contains)
                    .iter()
                    .any(|&n| graph.nodes[n].kind == Kind::Symbol && graph.nodes[n].name == name)
            {
                return Some(id);
            }
            // Resolve a child only beneath the selected package root.
            bases = vec![
                Path::new(&node.location.as_ref()?.path)
                    .parent()?
                    .to_owned(),
            ];
        }
        for base in &mut bases {
            append_dotted(base, name)?;
        }
        let ids = candidates(&bases, modules);
        if ids.len() > 1 {
            return None;
        }
        if let Some(id) = one(&ids) {
            return Some(id);
        }
    }
    base_id
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn python_guard_exports_and_imports() {
        let src = r#"
from . import helper as h
from ..pkg import thing
import os, local as loc
@decorate
def run():
    """Doc."""
    def nested():
        pass
    return nested
class Public:
    def method(self): pass
def _private(): pass
VALUE = 1
if __name__ == "__main__":
    run()
"#;
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_python::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(src, None).unwrap();
        let a = analyze(tree.root_node(), src, Path::new("pkg/main.py"));
        assert!(!a.syntax_error);
        let entry = |name: &str| a.definitions.iter().find(|d| d.name == name).unwrap().entry;
        assert_eq!(entry("run"), Some(EntryClass::Callable));
        assert_eq!(entry("Public"), Some(EntryClass::Type));
        assert_eq!(entry("VALUE"), Some(EntryClass::Value));
        assert_eq!(entry("__main__ guard"), Some(EntryClass::Launch));
        for name in ["nested", "method", "_private"] {
            assert_eq!(entry(name), None);
        }
        assert_eq!(a.imports.len(), 4);
        assert!(a.imports.iter().any(|i|matches!(i,Import::Python { module,member:Some(member) } if module=="." && member=="helper")));
    }
}
