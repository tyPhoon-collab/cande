//! Rust syntax facts.
use super::{Analysis, Definition, EntryClass, Import, SymbolKind, docs, interface, value};
use std::path::Path;
use tree_sitter::Node;

fn in_inline_module(mut node: Node<'_>) -> bool {
    while let Some(parent) = node.parent() {
        if parent.kind() == "mod_item" && parent.child_by_field_name("body").is_some() {
            return true;
        }
        node = parent;
    }
    false
}
fn rust_use_paths(node: Node<'_>, source: &str, prefix: &str, result: &mut Vec<Import>) {
    let join = |suffix: &str| {
        if prefix.is_empty() {
            suffix.to_owned()
        } else if suffix.is_empty() || suffix == "self" {
            prefix.to_owned()
        } else {
            format!("{prefix}::{suffix}")
        }
    };
    match node.kind() {
        "scoped_use_list" => {
            let path = node
                .child_by_field_name("path")
                .map(|x| value(x, source))
                .unwrap_or("");
            if let Some(list) = node.child_by_field_name("list") {
                rust_use_paths(list, source, &join(path), result);
            }
        }
        "use_list" => {
            for child in node.named_children(&mut node.walk()) {
                rust_use_paths(child, source, prefix, result);
            }
        }
        "use_as_clause" => {
            if let Some(p) = node.child_by_field_name("path") {
                rust_use_paths(p, source, prefix, result);
            }
        }
        "use_wildcard" => {
            let path = value(node, source)
                .trim_end_matches('*')
                .trim_end_matches("::");
            let full = join(path);
            if !full.is_empty() {
                result.push(Import::Use(full));
            }
        }
        "line_comment" | "block_comment" => {}
        _ => {
            let full = join(value(node, source));
            if !full.is_empty() {
                result.push(Import::Use(full));
            }
        }
    }
}
pub(super) fn analyze(root: Node<'_>, source: &str, path: &Path) -> Analysis {
    let mut result = Analysis {
        syntax_error: root.has_error(),
        interfaces: interface::collect(super::Language::Rust, root, source, path),
        ..Default::default()
    };
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        let kind = n.kind();
        let name = n
            .child_by_field_name("name")
            .map(|x| value(x, source).to_owned());
        if kind == "use_declaration" {
            if let Some(x) = n.child_by_field_name("argument") {
                let mut imports = Vec::new();
                rust_use_paths(x, source, "", &mut imports);
                for import in imports {
                    result.imports.push(match import {
                        Import::Use(s)
                            if in_inline_module(n)
                                && (s == "self"
                                    || s == "super"
                                    || s.starts_with("self::")
                                    || s.starts_with("super::")) =>
                        {
                            Import::Unresolved(format!("inline module scope: {s}"))
                        }
                        other => other,
                    });
                }
            }
        } else if kind == "mod_item"
            && n.child_by_field_name("body").is_none()
            && let Some(ref name) = name
        {
            let explicit_path = n
                .prev_named_sibling()
                .is_some_and(|p| p.kind() == "attribute_item" && value(p, source).contains("path"));
            result
                .imports
                .push(if in_inline_module(n) || explicit_path {
                    Import::Unresolved(format!("nonstandard module location: {name}"))
                } else {
                    Import::Mod(name.clone())
                });
        }
        if matches!(
            kind,
            "function_item"
                | "struct_item"
                | "enum_item"
                | "trait_item"
                | "type_item"
                | "const_item"
                | "static_item"
                | "mod_item"
        ) && let Some(name) = name.filter(|s| !s.is_empty())
        {
            let public = n
                .children(&mut n.walk())
                .any(|c| c.kind() == "visibility_modifier" && value(c, source) == "pub");
            let main = kind == "function_item"
                && name == "main"
                && n.parent().is_some_and(|p| p.kind() == "source_file")
                && (path.file_stem().is_some_and(|s| s == "main")
                    || path.components().any(|c| c.as_os_str() == "bin"));
            let entry = if main {
                Some(EntryClass::Launch)
            } else if public {
                Some(EntryClass::for_kind(kind))
            } else {
                None
            };
            let comment = docs(n, source);
            let detail = if comment.is_empty() {
                kind.to_owned()
            } else {
                format!("{kind}\n{comment}")
            };
            result.definitions.push(Definition {
                name,
                kind: SymbolKind::Other,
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
