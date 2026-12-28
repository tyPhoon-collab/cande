//! Dart symbol extraction from the grammar's upstream tags query, plus literal
//! library dependencies and a source-backed Flutter runApp entry candidate.
use super::{Analysis, Definition, EntryClass, Import, normalize, value};
use crate::model::{Evidence, Graph, Id, Kind, Relation, source_revision};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};
use tree_sitter::{Node, Query, QueryCursor, StreamingIterator};
use yaml_rust2::parser::{Event, Parser};

#[derive(Default)]
pub(super) struct Facts {
    imports: Vec<LibraryImport>,
    classes: BTreeSet<String>,
    launches: Vec<Launch>,
}
struct LibraryImport {
    uri: String,
    prefix: Option<String>,
    line: usize,
    restricted: bool,
}
struct Launch {
    line: usize,
    import_line: usize,
    import_uri: String,
    expression: String,
    names: Vec<Reference>,
}
struct Reference {
    name: String,
    prefix: Option<String>,
    line: usize,
}

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    node.named_children(&mut node.walk())
        .filter(|n| !n.is_extra())
        .collect()
}
fn child<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    children(node).into_iter().find(|n| n.kind() == kind)
}
fn identifier(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}
fn uri(node: Node<'_>, source: &str) -> Option<String> {
    let node = if node.kind() == "configurable_uri" {
        let inner = children(node);
        let [only] = inner.as_slice() else {
            return None;
        };
        *only
    } else {
        node
    };
    if node.kind() != "uri" {
        return None;
    }
    let text = value(node, source);
    let text = text.strip_prefix('r').unwrap_or(text);
    let inner = text
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .or_else(|| text.strip_prefix('"').and_then(|s| s.strip_suffix('"')))?;
    // Literal URI only; no escapes, interpolation, adjacent or multiline strings.
    (!inner.is_empty()
        && !inner
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '\'' | '"' | '$' | '\\' | '%' | '?' | '#')))
    .then(|| inner.to_owned())
}
fn import(node: Node<'_>, source: &str) -> Option<LibraryImport> {
    let spec = child(node, "import_specification")?;
    let uri = uri(spec.child_by_field_name("uri")?, source)?;
    Some(LibraryImport {
        uri,
        prefix: spec
            .child_by_field_name("alias")
            .map(|n| value(n, source).to_owned()),
        line: node.start_position().row + 1,
        restricted: child(spec, "combinator").is_some(),
    })
}
fn qualified_reference(n: Node<'_>, source: &str) -> Option<Reference> {
    let text = value(n, source);
    let (prefix, name) = if let Some((prefix, name)) = text.split_once('.') {
        (Some(prefix.to_owned()), name)
    } else {
        (None, text)
    };
    if !identifier(name) || prefix.as_deref().is_some_and(|p| !identifier(p)) {
        return None;
    }
    Some(Reference {
        name: name.into(),
        prefix,
        line: n.start_position().row + 1,
    })
}
fn constructor_chain(mut node: Node<'_>, source: &str) -> Vec<Reference> {
    let mut result = Vec::new();
    // Follow only the root expression and explicit child: argument chains.
    // Do not evaluate builders, variables, lists, callbacks or control flow.
    for _ in 0..32 {
        if node.kind() == "parenthesized_expression" {
            let Some(inner) = node.named_child(0) else {
                break;
            };
            node = inner;
            continue;
        }
        let function = match node.kind() {
            "call_expression" => node.child_by_field_name("function"),
            "const_object_expression" | "new_expression" => {
                if node.child_by_field_name("constructor").is_some() {
                    break;
                }
                node.child_by_field_name("type")
            }
            _ => None,
        };
        let Some(function) = function else {
            break;
        };
        let Some(reference) = qualified_reference(function, source) else {
            break;
        };
        result.push(reference);
        let Some(args) = node.child_by_field_name("arguments") else {
            break;
        };
        let child_args: Vec<_> = children(args)
            .into_iter()
            .filter(|n| {
                n.kind() == "named_argument"
                    && child(*n, "label")
                        .and_then(|l| l.named_child(0))
                        .is_some_and(|id| value(id, source) == "child")
            })
            .collect();
        let [arg] = child_args.as_slice() else {
            break;
        };
        let Some(next) = children(*arg).into_iter().find(|n| n.kind() != "label") else {
            break;
        };
        node = next;
    }
    result
}
fn flutter_import(uri: &str) -> bool {
    matches!(
        uri,
        "package:flutter/material.dart"
            | "package:flutter/widgets.dart"
            | "package:flutter/cupertino.dart"
    )
}
fn launch(main: Node<'_>, source: &str, facts: &Facts, defs: &[Definition]) -> Option<Launch> {
    let body = main.child_by_field_name("body")?;
    let inner = body.named_child(0)?;
    let expressions: Vec<_> = if inner.kind() == "block" {
        children(inner)
            .into_iter()
            .filter(|n| n.kind() == "expression_statement")
            .filter_map(|n| n.named_child(0))
            .collect()
    } else {
        vec![inner]
    };
    let candidates: Vec<_> = expressions
        .into_iter()
        .filter_map(|call| {
            if call.kind() != "call_expression" {
                return None;
            }
            let call_name = qualified_reference(call.child_by_field_name("function")?, source)?;
            if call_name.name != "runApp" {
                return None;
            }
            let sdk: Vec<_> = facts
                .imports
                .iter()
                .filter(|i| flutter_import(&i.uri) && !i.restricted && i.prefix == call_name.prefix)
                .collect();
            let [sdk] = sdk.as_slice() else {
                return None;
            };
            // Treat local shadowing conservatively; only a direct syntactic candidate.
            if defs.iter().any(|d| {
                d.name == call_name.name || call_name.prefix.as_ref().is_some_and(|p| &d.name == p)
            }) {
                return None;
            }
            let marker = call_name.prefix.as_deref().unwrap_or("runApp");
            let mut stack = vec![main];
            let mut marker_count = 0;
            while let Some(n) = stack.pop() {
                if n.kind() == "identifier" && value(n, source) == marker {
                    marker_count += 1;
                }
                stack.extend(children(n));
            }
            if marker_count != 1 {
                return None;
            }
            let args = children(call.child_by_field_name("arguments")?);
            let [arg] = args.as_slice() else {
                return None;
            };
            Some(Launch {
                line: call.start_position().row + 1,
                import_line: sdk.line,
                import_uri: sdk.uri.clone(),
                expression: value(*arg, source).chars().take(240).collect(),
                names: constructor_chain(*arg, source),
            })
        })
        .collect();
    if candidates.len() == 1 {
        candidates.into_iter().next()
    } else {
        None
    }
}

pub(super) fn analyze(root: Node<'_>, source: &str) -> Result<Analysis, String> {
    static TAGS: OnceLock<Result<Query, String>> = OnceLock::new();
    let query = TAGS
        .get_or_init(|| {
            Query::new(
                &tree_sitter_dart::LANGUAGE.into(),
                tree_sitter_dart::TAGS_QUERY,
            )
            .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)?;
    let mut result = Analysis {
        syntax_error: root.has_error(),
        ..Default::default()
    };
    let captures = query.capture_names();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, root, source.as_bytes());
    let mut definitions = BTreeMap::new();
    while let Some(m) = matches.next() {
        let name = m
            .captures
            .iter()
            .find(|c| captures[c.index as usize] == "name");
        let def = m
            .captures
            .iter()
            .find(|c| captures[c.index as usize].starts_with("definition."));
        let (Some(name), Some(def)) = (name, def) else {
            continue;
        };
        let category = captures[def.index as usize].trim_start_matches("definition.");
        let mut n = def.node;
        if n.kind() == "method_signature"
            && let Some(parent) = n.parent().filter(|p| p.kind() == "method_declaration")
        {
            n = parent;
        }
        let name = value(name.node, source).to_owned();
        let top = n.parent() == Some(root);
        let entry = if top && n.kind() == "function_declaration" && name == "main" {
            Some(EntryClass::Launch)
        } else if top && !name.starts_with('_') {
            Some(match category {
                "class" | "type" => EntryClass::Type,
                "variable" | "constant" => EntryClass::Value,
                _ => EntryClass::Callable,
            })
        } else {
            None
        };
        let line = n.start_position().row + 1;
        let end_line = n.end_position().row + 1;
        definitions
            .entry((n.start_byte(), n.end_byte(), name.clone()))
            .or_insert(Definition {
                qualified_class: None,
                name,
                kind: if category == "class" {
                    super::SymbolKind::Class
                } else {
                    super::SymbolKind::Other
                },
                detail: category.into(),
                line,
                end_line,
                entry,
            });
    }
    result.definitions = definitions.into_values().collect();
    for n in children(root) {
        if n.kind() == "class_declaration"
            && let Some(name) = n.child_by_field_name("name")
        {
            result.dart.classes.insert(value(name, source).into());
        }
        if n.kind() == "import_or_export" {
            if let Some(i) = child(n, "library_import") {
                if let Some(fact) = import(i, source) {
                    result.imports.push(Import::Dart(fact.uri.clone()));
                    result.dart.imports.push(fact);
                } else {
                    result
                        .imports
                        .push(Import::Unresolved(value(i, source).to_owned()));
                }
            } else if let Some(e) = child(n, "library_export") {
                result.imports.push(
                    e.child_by_field_name("uri")
                        .and_then(|u| uri(u, source))
                        .map(Import::Dart)
                        .unwrap_or_else(|| Import::Unresolved(value(e, source).to_owned())),
                );
            }
        } else if n.kind() == "part_directive" {
            result.imports.push(
                n.child_by_field_name("uri")
                    .and_then(|u| uri(u, source))
                    .map(Import::Dart)
                    .unwrap_or_else(|| Import::Unresolved(value(n, source).to_owned())),
            );
        }
    }
    if !result.syntax_error {
        for n in children(root).into_iter().filter(|n| {
            n.kind() == "function_declaration"
                && n.child_by_field_name("signature")
                    .and_then(|s| s.child_by_field_name("name"))
                    .is_some_and(|name| value(name, source) == "main")
        }) {
            if let Some(launch) = launch(n, source, &result.dart, &result.definitions) {
                result.dart.launches.push(launch);
            }
        }
    } else {
        result.dart.classes.clear();
    }
    Ok(result)
}

// Use YAML parser events rather than expanding aliases, and accept only one
// explicit scalar name at the document's top-level mapping.
fn package_name(text: &str) -> Option<String> {
    let mut parser = Parser::new_from_str(text);
    let (mut depth, mut docs) = (0usize, 0usize);
    let (mut key, mut seen_name, mut expect_key) = (false, false, true);
    let mut name = None;
    for _ in 0..100_000 {
        let (event, _) = parser.next_token().ok()?;
        match event {
            Event::DocumentStart => {
                docs += 1;
                if docs > 1 {
                    return None;
                }
            }
            Event::MappingStart(_, _) | Event::SequenceStart(_, _) => {
                if depth == 0 && !matches!(event, Event::MappingStart(_, _)) {
                    return None;
                }
                if depth == 1 {
                    if !expect_key && key {
                        return None;
                    }
                    expect_key = !expect_key;
                    key = false;
                }
                depth += 1;
                if depth > 64 {
                    return None;
                }
            }
            Event::MappingEnd | Event::SequenceEnd => {
                depth = depth.checked_sub(1)?;
            }
            Event::Scalar(s, _, _, tag) if depth == 1 => {
                if expect_key {
                    key = s == "name";
                    if key {
                        if seen_name {
                            return None;
                        }
                        seen_name = true;
                    }
                } else if key {
                    if tag.is_some() || !identifier(&s) {
                        return None;
                    }
                    name = Some(s);
                }
                expect_key = !expect_key;
            }
            Event::Alias(_) if depth == 1 => {
                if !expect_key && key {
                    return None;
                }
                expect_key = !expect_key;
                key = false;
            }
            Event::StreamEnd => return if depth == 0 && docs == 1 { name } else { None },
            _ => {}
        }
    }
    None
}

pub(super) type Packages = BTreeMap<String, Vec<PathBuf>>;
pub(super) fn packages(root: &Path, mut paths: Vec<PathBuf>, graph: &mut Graph) -> Packages {
    paths.sort();
    let mut packages = Packages::new();
    for abs in paths {
        let Ok(path) = abs.strip_prefix(root) else {
            continue;
        };
        if !fs::metadata(&abs).is_ok_and(|m| m.len() <= 1_000_000) {
            continue;
        }
        let Ok(src) = fs::read_to_string(&abs) else {
            continue;
        };
        graph
            .source_revisions
            .insert(path.to_string_lossy().into_owned(), source_revision(&src));
        if let Some(name) = package_name(&src) {
            packages
                .entry(name)
                .or_default()
                .push(path.parent().unwrap_or(Path::new("")).join("lib"));
        }
    }
    packages
}
pub(super) fn resolve(
    path: &Path,
    uri: &str,
    packages: &Packages,
    modules: &BTreeMap<PathBuf, Id>,
) -> Option<Id> {
    let path = if let Some(package) = uri.strip_prefix("package:") {
        let (name, file) = package.split_once('/')?;
        let [lib] = packages.get(name)?.as_slice() else {
            return None;
        };
        if Path::new(file).is_absolute() {
            return None;
        }
        let target = normalize(&lib.join(file));
        if !target.starts_with(lib) {
            return None;
        }
        target
    } else {
        if uri.contains(':') || Path::new(uri).is_absolute() {
            return None;
        }
        normalize(&path.parent().unwrap_or(Path::new("")).join(uri))
    };
    if path.extension().is_none_or(|e| e != "dart") {
        return None;
    }
    modules.get(&path).copied()
}

fn find_class(graph: &Graph, module: Id, name: &str) -> Option<Id> {
    let matches: Vec<_> = graph
        .outgoing(module, Relation::Contains)
        .into_iter()
        .filter(|&id| {
            graph.nodes()[id].kind == Kind::Symbol
                && graph.nodes()[id].name == name
                && graph.nodes()[id].symbol_kind == Some(super::SymbolKind::Class)
        })
        .collect();
    if matches.len() == 1 {
        matches.first().copied()
    } else {
        None
    }
}
pub(super) fn index(
    facts: BTreeMap<PathBuf, Facts>,
    packages: &Packages,
    modules: &BTreeMap<PathBuf, Id>,
    graph: &mut Graph,
    groups: &BTreeMap<EntryClass, Id>,
) {
    let Some(&group) = groups.get(&EntryClass::Launch) else {
        return;
    };
    for (path, fact) in &facts {
        let [launch] = fact.launches.as_slice() else {
            continue;
        };
        let entries: Vec<_> = graph
            .entry_children(group)
            .into_iter()
            .filter(|&id| {
                let node = &graph.nodes()[id];
                node.location
                    .as_ref()
                    .is_some_and(|loc| Path::new(&loc.path) == path)
                    && graph
                        .entry_target(id)
                        .is_some_and(|target| graph.nodes()[target].name == "main")
            })
            .collect();
        let [entry] = entries.as_slice() else {
            continue;
        };
        let path_str = path.to_string_lossy().into_owned();
        let mut evidence = vec![
            Evidence {
                path: path_str.clone(),
                line: Some(launch.import_line),
                field: "Flutter SDK import".into(),
                value: launch.import_uri.clone(),
            },
            Evidence {
                path: path_str.clone(),
                line: Some(launch.line),
                field: "runApp argument (syntax)".into(),
                value: launch.expression.clone(),
            },
        ];
        let mut targets = BTreeSet::new();
        for reference in &launch.names {
            let mut candidates = BTreeSet::new();
            if reference.prefix.is_none() && fact.classes.contains(&reference.name) {
                if let Some(id) = modules
                    .get(path)
                    .and_then(|&m| find_class(graph, m, &reference.name))
                {
                    candidates.insert(id);
                }
            } else if !reference.name.starts_with('_') {
                for import in fact
                    .imports
                    .iter()
                    .filter(|i| !i.restricted && i.prefix == reference.prefix)
                {
                    let Some(module) = resolve(path, &import.uri, packages, modules) else {
                        continue;
                    };
                    let Some(loc) = &graph.nodes()[module].location else {
                        continue;
                    };
                    if facts
                        .get(Path::new(&loc.path))
                        .is_some_and(|f| f.classes.contains(&reference.name))
                        && let Some(id) = find_class(graph, module, &reference.name)
                    {
                        candidates.insert(id);
                    }
                }
            }
            if candidates.len() == 1 {
                targets.extend(candidates);
                evidence.push(Evidence {
                    path: path_str.clone(),
                    line: Some(reference.line),
                    field: "runApp constructor/child expression (syntax candidate)".into(),
                    value: reference.name.clone(),
                });
            }
        }
        let location = graph.nodes()[*entry].location.clone();
        graph.describe_entry(*entry, format!("Flutter · main · {path_str}"), "Flutter runApp source candidate; local constructor/child links are syntactic, not a widget tree or runtime proof".into(), location);
        graph.set_entry_evidence(*entry, evidence);
        for target in targets {
            graph.link(*entry, target, Relation::Exposes);
        }
    }
}
