//! JavaScript and TypeScript syntax facts.
use super::{Analysis, Definition, EntryClass, Import, SymbolKind, docs, interface, value};
use std::path::Path;
use tree_sitter::Node;

fn ecma_exports(root: Node<'_>, source: &str) -> std::collections::BTreeSet<String> {
    let mut result = std::collections::BTreeSet::new();
    for export in root.named_children(&mut root.walk()) {
        if export.kind() != "export_statement" || export.child_by_field_name("source").is_some() {
            continue;
        }
        for clause in export
            .named_children(&mut export.walk())
            .filter(|n| n.kind() == "export_clause")
        {
            for spec in clause
                .named_children(&mut clause.walk())
                .filter(|n| n.kind() == "export_specifier")
            {
                if let Some(name) = spec.child_by_field_name("name") {
                    result.insert(value(name, source).to_owned());
                }
            }
        }
    }
    result
}
fn ecma_call_import(n: Node<'_>, source: &str) -> Option<Import> {
    let f = n.child_by_field_name("function")?;
    if !matches!(value(f, source), "require" | "import") {
        return None;
    }
    let args = n.child_by_field_name("arguments")?;
    let mut cursor = args.walk();
    let nodes: Vec<_> = args
        .named_children(&mut cursor)
        .filter(|n| n.kind() != "comment")
        .collect();
    let [arg] = nodes.as_slice() else {
        return None;
    };
    if arg.kind() != "string" {
        return None;
    }
    let name = value(*arg, source).trim_matches(['"', '\'']);
    if name.starts_with("./") || name.starts_with("../") {
        Some(Import::Relative(name.to_owned()))
    } else {
        None
    }
}
fn ecma_export_definition(n: Node<'_>, source: &str) -> Option<Definition> {
    let (name, rhs) =
        if n.kind() == "export_statement" && n.parent().is_some_and(|p| p.kind() == "program") {
            let rhs = n
                .child_by_field_name("value")
                .or_else(|| n.child_by_field_name("declaration"))?;
            if !value(n, source).trim_start().starts_with("export default")
                || rhs.child_by_field_name("name").is_some()
            {
                return None;
            }
            ("default".to_owned(), rhs)
        } else if n.kind() == "assignment_expression"
            && n.parent()
                .and_then(|p| p.parent())
                .is_some_and(|p| p.kind() == "program")
        {
            let left = n.child_by_field_name("left")?;
            let name = value(left, source);
            let name = if name == "module.exports" {
                "default"
            } else {
                name.strip_prefix("module.exports.")
                    .or_else(|| name.strip_prefix("exports."))?
            };
            if name.is_empty()
                || !name
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
            {
                return None;
            }
            (name.to_owned(), n.child_by_field_name("right")?)
        } else {
            return None;
        };
    Some(Definition {
        name,
        kind: SymbolKind::Other,
        qualified_class: None,
        detail: format!("{} · syntactic export", rhs.kind()),
        line: n.start_position().row + 1,
        end_line: n.end_position().row + 1,
        entry: Some(EntryClass::for_kind(rhs.kind())),
    })
}
pub(super) fn analyze(
    language: super::Language,
    root: Node<'_>,
    source: &str,
    path: &Path,
) -> Analysis {
    let exported = ecma_exports(root, source);
    let mut result = Analysis {
        syntax_error: root.has_error(),
        interfaces: interface::collect(language, root, source, path),
        ..Default::default()
    };
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        let kind = n.kind();
        let name = n
            .child_by_field_name("name")
            .map(|x| value(x, source).to_owned());
        if matches!(kind, "import_statement" | "export_statement")
            && let Some(x) = n.child_by_field_name("source")
        {
            let s = value(x, source).trim_matches(['"', '\'']);
            if s.starts_with('.') {
                result.imports.push(Import::Relative(s.to_owned()));
            }
        }
        if kind == "call_expression" {
            if let Some(import) = ecma_call_import(n, source) {
                result.imports.push(import);
            }
        } else if let Some(def) = ecma_export_definition(n, source) {
            result.definitions.push(def);
        }
        let variable = kind == "variable_declarator"
            && n.parent().and_then(|p| p.parent()).is_some_and(|p| {
                matches!(p.kind(), "source_file" | "program" | "export_statement")
            });
        if (variable
            || matches!(
                kind,
                "function_declaration"
                    | "generator_function_declaration"
                    | "class_declaration"
                    | "interface_declaration"
                    | "type_alias_declaration"
                    | "enum_declaration"
                    | "method_definition"
            ))
            && let Some(name) = name.filter(|s| !s.is_empty())
        {
            let top = n.parent().is_some_and(|p| {
                p.kind() == "program"
                    || (variable && p.parent().is_some_and(|q| q.kind() == "program"))
            });
            let explicit = n.parent().is_some_and(|p| {
                p.kind() == "export_statement"
                    || (variable && p.parent().is_some_and(|q| q.kind() == "export_statement"))
            });
            let entry = (explicit || (top && exported.contains(&name))).then(|| {
                if variable {
                    n.child_by_field_name("value")
                        .map(|v| EntryClass::for_kind(v.kind()))
                        .unwrap_or(EntryClass::Value)
                } else {
                    EntryClass::for_kind(kind)
                }
            });
            let comment = docs(n, source);
            let detail = if comment.is_empty() {
                kind.to_owned()
            } else {
                format!("{kind}\n{comment}")
            };
            result.definitions.push(Definition {
                name,
                kind: if kind == "class_declaration" {
                    SymbolKind::Class
                } else {
                    SymbolKind::Other
                },
                qualified_class: None,
                detail,
                line: n.start_position().row + 1,
                end_line: n.end_position().row + 1,
                entry,
            });
        }
        let children: Vec<_> = n.named_children(&mut n.walk()).collect();
        stack.extend(children.into_iter().rev());
    }
    result
}
