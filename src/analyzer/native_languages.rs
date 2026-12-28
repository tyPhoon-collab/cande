//! Syntactic Swift and Kotlin adapters. Build targets and runtime semantics
//! are intentionally not inferred from names alone.
use super::{Analysis, Definition, EntryClass, Import, Language, docs, value};
use std::path::Path;
use tree_sitter::Node;

fn child<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    node.named_children(&mut node.walk())
        .find(|n| n.kind() == kind)
}

fn modifiers<'a>(node: Node<'a>, kind: &str) -> Vec<Node<'a>> {
    child(node, "modifiers")
        .map(|m| {
            m.named_children(&mut m.walk())
                .filter(|n| n.kind() == kind)
                .collect()
        })
        .unwrap_or_default()
}

fn attribute(node: Node<'_>, source: &str, kind: &str, name: &str) -> bool {
    modifiers(node, kind)
        .into_iter()
        .chain(
            node.named_children(&mut node.walk())
                .filter(|n| n.kind() == kind),
        )
        .any(|n| value(n, source).trim() == name)
}

fn definition(
    node: Node<'_>,
    name: &str,
    kind: &str,
    source: &str,
    entry: Option<EntryClass>,
) -> Definition {
    let comment = docs(node, source);
    Definition {
        qualified_class: None,
        kind: super::SymbolKind::Other,
        name: name.to_owned(),
        detail: if comment.is_empty() {
            kind.to_owned()
        } else {
            format!("{kind}\n{comment}")
        },
        line: node.start_position().row + 1,
        end_line: node.end_position().row + 1,
        entry,
    }
}

fn swift_names<'a>(node: Node<'_>, source: &'a str) -> Vec<&'a str> {
    match node.kind() {
        "init_declaration" => vec!["init"],
        "deinit_declaration" => vec!["deinit"],
        "property_declaration" | "protocol_property_declaration" => node
            .named_children(&mut node.walk())
            .filter(|c| c.kind() == "pattern")
            .filter_map(|p| p.child_by_field_name("bound_identifier"))
            .map(|p| value(p, source))
            .collect(),
        _ => node
            .child_by_field_name("name")
            .map(|n| value(n, source))
            .into_iter()
            .collect(),
    }
}

fn swift(root: Node<'_>, source: &str, path: &Path) -> Analysis {
    let mut result = Analysis {
        syntax_error: root.has_error(),
        ..Default::default()
    };
    let mut stack = vec![root];
    let mut has_main = false;
    while let Some(n) = stack.pop() {
        let kind = n.kind();
        let top = n.parent() == Some(root);
        if kind == "import_declaration" {
            // Swift imports modules, not source files; the target graph is
            // unavailable until SwiftPM/Xcode build settings are modeled.
            result
                .imports
                .push(Import::Unresolved(value(n, source).trim().to_owned()));
        }
        let class = match kind {
            "class_declaration" | "protocol_declaration" | "typealias_declaration" => {
                Some(EntryClass::Type)
            }
            "function_declaration"
            | "protocol_function_declaration"
            | "init_declaration"
            | "deinit_declaration" => Some(EntryClass::Callable),
            "property_declaration" | "protocol_property_declaration" => Some(EntryClass::Value),
            _ => None,
        };
        if let Some(class) = class
            && n.parent().is_some_and(|p| {
                matches!(
                    p.kind(),
                    "source_file" | "class_body" | "protocol_body" | "enum_class_body"
                )
            })
        {
            let public = modifiers(n, "visibility_modifier")
                .iter()
                .any(|m| matches!(value(*m, source), "public" | "open"));
            let launch =
                top && kind == "class_declaration" && attribute(n, source, "attribute", "@main");
            let detail = n
                .child_by_field_name("declaration_kind")
                .map_or(kind, |k| value(k, source));
            let entry = if launch {
                has_main = true;
                Some(EntryClass::Launch)
            } else if public && detail != "extension" {
                Some(class)
            } else {
                None
            };
            for name in swift_names(n, source).into_iter().filter(|s| !s.is_empty()) {
                result
                    .definitions
                    .push(definition(n, name, detail, source, entry));
            }
        }
        let children: Vec<_> = n.named_children(&mut n.walk()).collect();
        stack.extend(children.into_iter().rev());
    }
    if !has_main && path.file_name().is_some_and(|name| name == "main.swift") {
        result.definitions.push(Definition {
            qualified_class: None,
            kind: super::SymbolKind::Other,
            name: "main.swift".into(),
            detail: "Conventional Swift entry file; target not verified".into(),
            line: 1,
            end_line: source.lines().count().max(1),
            entry: Some(EntryClass::Launch),
        });
    }
    result
}

fn kotlin_names<'a>(node: Node<'_>, source: &'a str) -> Vec<&'a str> {
    match node.kind() {
        "property_declaration" => {
            let mut names = Vec::new();
            for n in node.named_children(&mut node.walk()) {
                if n.kind() == "variable_declaration" {
                    if let Some(id) = child(n, "identifier") {
                        names.push(value(id, source));
                    }
                } else if n.kind() == "multi_variable_declaration" {
                    names.extend(
                        n.named_children(&mut n.walk())
                            .filter(|c| c.kind() == "variable_declaration")
                            .filter_map(|c| child(c, "identifier"))
                            .map(|c| value(c, source)),
                    );
                }
            }
            names
        }
        "type_alias" => node
            .child_by_field_name("type")
            .map(|n| value(n, source))
            .into_iter()
            .collect(),
        "secondary_constructor" => vec!["constructor"],
        _ => node
            .child_by_field_name("name")
            .map(|n| value(n, source))
            .into_iter()
            .collect(),
    }
}

// Read only the direct literal assignment in a single top-level android block.
// Do not evaluate Gradle scripts, variables, interpolation or convention plugins.
fn android_namespace(root: Node<'_>, source: &str) -> Option<(String, usize)> {
    let blocks: Vec<_> = root
        .named_children(&mut root.walk())
        .filter(|n| {
            n.kind() == "call_expression"
                && n.named_child(0)
                    .is_some_and(|c| c.kind() == "identifier" && value(c, source) == "android")
        })
        .collect();
    let [block] = blocks.as_slice() else {
        return None;
    };
    let lambda = child(child(*block, "annotated_lambda")?, "lambda_literal")?;
    let assignments: Vec<_> = lambda
        .named_children(&mut lambda.walk())
        .filter(|n| {
            n.kind() == "assignment"
                && n.child_by_field_name("left")
                    .is_some_and(|l| l.kind() == "identifier" && value(l, source) == "namespace")
        })
        .collect();
    let [assignment] = assignments.as_slice() else {
        return None;
    };
    if value(assignment.child_by_field_name("operator")?, source) != "=" {
        return None;
    }
    let rhs = assignment.child_by_field_name("right")?;
    if rhs.kind() != "string_literal" || rhs.named_child_count() != 1 {
        return None;
    }
    let literal = rhs.named_child(0)?;
    if literal.kind() != "string_content" {
        return None;
    }
    Some((
        value(literal, source).to_owned(),
        assignment.start_position().row + 1,
    ))
}

fn kotlin(root: Node<'_>, source: &str, path: &Path) -> Analysis {
    let mut result = Analysis {
        syntax_error: root.has_error(),
        ..Default::default()
    };
    if !result.syntax_error && path.file_name().is_some_and(|n| n == "build.gradle.kts") {
        result.android_namespace = android_namespace(root, source);
    }
    let package = child(root, "package_header")
        .and_then(|n| child(n, "qualified_identifier"))
        .map(|p| value(p, source))
        .unwrap_or("");
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        let kind = n.kind();
        let top = n.parent() == Some(root);
        if kind == "import" {
            let statement = value(n, source).trim();
            if statement.trim_end_matches(';').trim_end().ends_with('*') {
                result
                    .imports
                    .push(Import::Unresolved(statement.to_owned()));
            } else if let Some(qualified) =
                child(n, "qualified_identifier").or_else(|| child(n, "identifier"))
            {
                result
                    .imports
                    .push(Import::Kotlin(value(qualified, source).to_owned()));
            }
        }
        let class = match kind {
            "class_declaration" | "object_declaration" | "type_alias" => Some(EntryClass::Type),
            "function_declaration" | "secondary_constructor" => Some(EntryClass::Callable),
            "property_declaration" => Some(EntryClass::Value),
            _ => None,
        };
        if let Some(class) = class
            && n.parent().is_some_and(|p| {
                matches!(p.kind(), "source_file" | "class_body" | "enum_class_body")
            })
        {
            let public = !modifiers(n, "visibility_modifier")
                .iter()
                .any(|m| matches!(value(*m, source), "private" | "internal" | "protected"));
            let detail = if kind == "class_declaration" {
                n.children(&mut n.walk())
                    .find(|c| matches!(c.kind(), "interface" | "class"))
                    .map_or(kind, |c| c.kind())
            } else {
                kind
            };
            for name in kotlin_names(n, source)
                .into_iter()
                .filter(|s| !s.is_empty())
            {
                // For the MVP, only direct top-level public/default-public
                // names are package-qualified import candidates.
                let mut qualified_class = None;
                let entry = if public && top {
                    let qualified = if package.is_empty() {
                        name.to_owned()
                    } else {
                        format!("{package}.{name}")
                    };
                    if !result.syntax_error {
                        if detail == "class" && path.extension().is_some_and(|e| e == "kt") {
                            qualified_class = Some(qualified.clone());
                        }
                        result.qualified_names.push(qualified);
                    }
                    let receiver = n.child_by_field_name("name").is_some_and(|named| {
                        n.named_children(&mut n.walk()).any(|c| {
                            c.end_byte() <= named.start_byte()
                                && matches!(
                                    c.kind(),
                                    "user_type"
                                        | "nullable_type"
                                        | "parenthesized_type"
                                        | "function_type"
                                )
                        })
                    });
                    if kind == "function_declaration"
                        && name == "main"
                        && !receiver
                        && child(n, "function_body").is_some()
                    {
                        Some(EntryClass::Launch)
                    } else {
                        Some(class)
                    }
                } else {
                    None
                };
                let mut def = definition(n, name, detail, source, entry);
                def.qualified_class = qualified_class;
                result.definitions.push(def);
            }
        }
        let children: Vec<_> = n.named_children(&mut n.walk()).collect();
        stack.extend(children.into_iter().rev());
    }
    result
}

pub(super) fn analyze(language: Language, root: Node<'_>, source: &str, path: &Path) -> Analysis {
    match language {
        Language::Swift => swift(root, source, path),
        Language::Kotlin => kotlin(root, source, path),
        _ => unreachable!("native language adapter"),
    }
}
