use crate::model::{Graph, Id, Kind, Location, Relation, source_revision};
use std::{
    collections::BTreeMap,
    error::Error,
    fs,
    path::{Component, Path, PathBuf},
};
use tree_sitter::{Node, Parser};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Language {
    Rust,
    TypeScript,
    Tsx,
}
impl Language {
    fn name(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::TypeScript | Self::Tsx => "TypeScript",
        }
    }
    fn from_path(p: &Path) -> Option<Self> {
        match p.extension()?.to_str()? {
            "rs" => Some(Self::Rust),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum EntryClass {
    Launch,
    Callable,
    Type,
    Value,
    Module,
}
impl EntryClass {
    fn label(self) -> &'static str {
        match self {
            Self::Launch => "1 Launch",
            Self::Callable => "2 Callables",
            Self::Type => "3 Types",
            Self::Value => "4 Values",
            Self::Module => "5 Modules",
        }
    }
    fn for_kind(kind: &str) -> Self {
        match kind {
            "function_item"
            | "function_declaration"
            | "generator_function_declaration"
            | "method_definition" => Self::Callable,
            "struct_item"
            | "enum_item"
            | "trait_item"
            | "type_item"
            | "class_declaration"
            | "interface_declaration"
            | "type_alias_declaration"
            | "enum_declaration" => Self::Type,
            "mod_item" => Self::Module,
            _ => Self::Value,
        }
    }
}
#[derive(Debug)]
struct Definition {
    name: String,
    detail: String,
    line: usize,
    end_line: usize,
    entry: Option<EntryClass>,
}
#[derive(Debug)]
enum Import {
    Unresolved(String),
    Use(String),
    Mod(String),
    Relative(String),
}
#[derive(Default)]
struct Analysis {
    definitions: Vec<Definition>,
    imports: Vec<Import>,
    syntax_error: bool,
}
trait LanguageAdapter {
    fn analyze(&self, source: &str, path: &Path) -> Result<Analysis, Box<dyn Error>>;
}
struct TreeSitterAdapter(Language);
fn in_inline_module(mut node: Node<'_>) -> bool {
    while let Some(parent) = node.parent() {
        if parent.kind() == "mod_item" && parent.child_by_field_name("body").is_some() {
            return true;
        }
        node = parent;
    }
    false
}
fn value<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    node.utf8_text(source.as_bytes()).unwrap_or("")
}
fn docs(node: Node<'_>, source: &str) -> String {
    let mut lines = Vec::new();
    let mut prev = node.prev_named_sibling();
    while let Some(n) = prev {
        let t = value(n, source).trim();
        if !(t.starts_with("///") || t.starts_with("/**")) {
            break;
        }
        lines.push(t.to_owned());
        prev = n.prev_named_sibling();
    }
    lines.reverse();
    lines.join("\n")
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
impl LanguageAdapter for TreeSitterAdapter {
    fn analyze(&self, source: &str, path: &Path) -> Result<Analysis, Box<dyn Error>> {
        let mut parser = Parser::new();
        let grammar = match self.0 {
            Language::Rust => tree_sitter_rust::LANGUAGE.into(),
            Language::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Language::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
        };
        parser.set_language(&grammar)?;
        let tree = parser
            .parse(source, None)
            .ok_or("parser returned no tree")?;
        let mut result = Analysis {
            syntax_error: tree.root_node().has_error(),
            ..Default::default()
        };
        let mut stack = vec![tree.root_node()];
        while let Some(n) = stack.pop() {
            let kind = n.kind();
            let name = n
                .child_by_field_name("name")
                .map(|x| value(x, source).to_owned());
            let is_rust = self.0 == Language::Rust;
            if is_rust && kind == "use_declaration" {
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
            } else if is_rust && kind == "mod_item" && n.child_by_field_name("body").is_none() {
                if let Some(ref name) = name {
                    let explicit_path = n.prev_named_sibling().is_some_and(|p| {
                        p.kind() == "attribute_item" && value(p, source).contains("path")
                    });
                    result
                        .imports
                        .push(if in_inline_module(n) || explicit_path {
                            Import::Unresolved(format!("nonstandard module location: {name}"))
                        } else {
                            Import::Mod(name.clone())
                        });
                }
            } else if !is_rust
                && matches!(kind, "import_statement" | "export_statement")
                && let Some(x) = n.child_by_field_name("source")
            {
                let s = value(x, source).trim_matches(['"', '\'']);
                if s.starts_with('.') {
                    result.imports.push(Import::Relative(s.to_owned()));
                }
            }
            let variable = kind == "variable_declarator"
                && n.parent().and_then(|p| p.parent()).is_some_and(|p| {
                    matches!(p.kind(), "source_file" | "program" | "export_statement")
                });
            let definition = if is_rust {
                matches!(
                    kind,
                    "function_item"
                        | "struct_item"
                        | "enum_item"
                        | "trait_item"
                        | "type_item"
                        | "const_item"
                        | "static_item"
                        | "mod_item"
                )
            } else {
                variable
                    || matches!(
                        kind,
                        "function_declaration"
                            | "generator_function_declaration"
                            | "class_declaration"
                            | "interface_declaration"
                            | "type_alias_declaration"
                            | "enum_declaration"
                            | "method_definition"
                    )
            };
            if definition && let Some(name) = name.filter(|s| !s.is_empty()) {
                let entry = if is_rust {
                    let public = n
                        .children(&mut n.walk())
                        .any(|c| c.kind() == "visibility_modifier" && value(c, source) == "pub");
                    let main = kind == "function_item"
                        && name == "main"
                        && n.parent().is_some_and(|p| p.kind() == "source_file")
                        && (path.file_stem().is_some_and(|s| s == "main")
                            || path.components().any(|c| c.as_os_str() == "bin"));
                    if main {
                        Some(EntryClass::Launch)
                    } else if public {
                        Some(EntryClass::for_kind(kind))
                    } else {
                        None
                    }
                } else {
                    n.parent()
                        .is_some_and(|p| {
                            p.kind() == "export_statement"
                                || (variable
                                    && p.parent().is_some_and(|q| q.kind() == "export_statement"))
                        })
                        .then(|| EntryClass::for_kind(kind))
                };
                let comment = docs(n, source);
                let detail = if comment.is_empty() {
                    kind.to_owned()
                } else {
                    format!("{kind}\n{comment}")
                };
                result.definitions.push(Definition {
                    name,
                    detail,
                    line: n.start_position().row + 1,
                    end_line: n.end_position().row + 1,
                    entry,
                });
            }
            let children: Vec<_> = n.named_children(&mut n.walk()).collect();
            stack.extend(children.into_iter().rev());
        }
        Ok(result)
    }
}
fn normalize(p: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !result.pop() {
                    return PathBuf::from("..");
                }
            }
            _ => result.push(c.as_os_str()),
        }
    }
    result
}
fn module_candidates(base: &Path, rust: bool) -> Vec<PathBuf> {
    if rust {
        vec![
            base.with_extension("rs"),
            base.join("mod.rs"),
            base.join("lib.rs"),
            base.join("main.rs"),
        ]
    } else {
        let mut p = vec![base.to_owned()];
        if let Some(ext) = base.extension().and_then(|s| s.to_str()) {
            match ext {
                "js" => p.push(base.with_extension("ts")),
                "jsx" => p.push(base.with_extension("tsx")),
                "mjs" => p.push(base.with_extension("mts")),
                "cjs" => p.push(base.with_extension("cts")),
                _ => {}
            }
        }
        // Dotted basenames such as foo.test resolve as foo.test.ts, not foo.ts.
        for ext in ["ts", "tsx", "mts", "cts"] {
            let mut name = base.as_os_str().to_os_string();
            name.push(format!(".{ext}"));
            p.push(PathBuf::from(name));
            p.push(base.join(format!("index.{ext}")));
        }
        p
    }
}
fn rust_module_dir(path: &Path) -> PathBuf {
    let parent = path.parent().unwrap_or(Path::new(""));
    if path
        .file_stem()
        .is_some_and(|s| matches!(s.to_str(), Some("main" | "lib" | "mod")))
    {
        parent.to_owned()
    } else {
        path.with_extension("")
    }
}
fn rust_crate_dir(root: &Path, path: &Path) -> PathBuf {
    for anc in path.ancestors().skip(1) {
        if root.join(anc).join("Cargo.toml").is_file() {
            return anc.join("src");
        }
    }
    path.ancestors()
        .find(|p| p.file_name().is_some_and(|s| s == "src"))
        .unwrap_or(Path::new(""))
        .to_owned()
}
fn resolve(
    root: &Path,
    path: &Path,
    import: &Import,
    modules: &BTreeMap<PathBuf, Id>,
    graph: &Graph,
) -> Option<Id> {
    let lookup = |base: &Path, rust| {
        let ids: Vec<_> = module_candidates(&normalize(base), rust)
            .into_iter()
            .filter_map(|p| modules.get(&p).copied())
            .collect();
        // Rust ambiguity should not become a guessed dependency.
        if ids.len() != 1 {
            None
        } else {
            ids.first().copied()
        }
    };
    match import {
        Import::Unresolved(_) => None,
        Import::Relative(s) => lookup(&path.parent().unwrap_or(Path::new("")).join(s), false),
        Import::Mod(s) => lookup(&rust_module_dir(path).join(s), true),
        Import::Use(s) => {
            let prefix = s.split(['{', '*']).next()?.trim().trim_end_matches("::");
            let mut parts = prefix.split("::").map(str::trim);
            let mut base = match parts.next()? {
                "crate" => rust_crate_dir(root, path),
                "self" => rust_module_dir(path),
                "super" => rust_module_dir(path).parent()?.to_owned(),
                _ => return None,
            };
            for p in parts {
                if p == "super" {
                    base.pop();
                } else if !p.is_empty() && p.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    base.push(p);
                } else {
                    break;
                }
            }
            // The last component may be a symbol. Do not walk arbitrary ancestors,
            // as that would silently turn unresolved paths into false dependencies.
            lookup(&base, true).or_else(|| {
                let id = lookup(base.parent()?, true)?;
                let name = base.file_name()?.to_str()?;
                graph
                    .outgoing(id, Relation::Contains)
                    .iter()
                    .any(|&n| graph.nodes[n].kind == Kind::Symbol && graph.nodes[n].name == name)
                    .then_some(id)
            })
        }
    }
}
fn module_group(graph: &mut Graph, groups: &mut BTreeMap<PathBuf, Id>, path: &Path) -> Id {
    let mut parent = 0;
    let mut prefix = PathBuf::new();
    for component in path.parent().unwrap_or(Path::new("")).components() {
        let name = component.as_os_str().to_string_lossy();
        prefix.push(component.as_os_str());
        // A conventional top-level src directory is not a meaningful extra level.
        if prefix == Path::new("src") {
            continue;
        }
        let id = if let Some(id) = groups.get(&prefix) {
            *id
        } else {
            let id = graph.add(
                Kind::Module,
                name.into_owned(),
                format!("Source directory group: {}", prefix.display()),
                None,
            );
            graph.link(parent, id, Relation::Contains);
            groups.insert(prefix.clone(), id);
            id
        };
        parent = id;
    }
    parent
}
pub fn index(root: &Path) -> Result<Graph, Box<dyn Error>> {
    if !root.is_dir() {
        return Err("project path must be a directory".into());
    }
    let mut graph = Graph::new(
        root.file_name()
            .unwrap_or(root.as_os_str())
            .to_string_lossy()
            .into_owned(),
    );
    let mut entry_groups = BTreeMap::<EntryClass, Id>::new();
    let mut entry_modules = BTreeMap::<(EntryClass, String), Id>::new();
    let mut builder = ignore::WalkBuilder::new(root);
    builder
        .require_git(false)
        .git_global(false)
        .follow_links(false)
        .filter_entry(|e| {
            !matches!(
                e.file_name().to_str(),
                Some(".git" | "target" | "node_modules" | "dist" | "build" | ".cande-cache")
            )
        });
    let mut paths = Vec::new();
    for entry in builder.build() {
        match entry {
            Ok(e)
                if e.file_type().is_some_and(|f| f.is_file())
                    && Language::from_path(e.path()).is_some() =>
            {
                paths.push(e.into_path())
            }
            Err(e) => graph.warnings.push(e.to_string()),
            _ => {}
        }
    }
    paths.sort();
    let mut modules = BTreeMap::new();
    let mut groups = BTreeMap::new();
    let mut imports = Vec::new();
    for abs in paths {
        let path = abs.strip_prefix(root)?.to_owned();
        let language = Language::from_path(&path).unwrap();
        let metadata = match fs::metadata(&abs) {
            Ok(m) => m,
            Err(e) => {
                graph.warnings.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        if metadata.len() > 2_000_000 {
            graph
                .warnings
                .push(format!("Skipped large source: {}", path.display()));
            continue;
        }
        let source = match fs::read_to_string(&abs) {
            Ok(s) => s,
            Err(e) => {
                graph.warnings.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        let label = path.to_string_lossy().into_owned();
        graph
            .source_revisions
            .insert(label.clone(), source_revision(&source));
        let location = Location {
            path: label.clone(),
            line: 1,
            end_line: source.lines().count().max(1),
        };
        let parent = module_group(&mut graph, &mut groups, &path);
        let name = path
            .file_stem()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        let module = graph.add(
            Kind::Module,
            name,
            format!("{} source module · {label}", language.name()),
            Some(location.clone()),
        );
        let file = graph.add(
            Kind::File,
            label.clone(),
            language.name().into(),
            Some(location),
        );
        graph.link(parent, module, Relation::Contains);
        graph.link(module, file, Relation::Contains);
        modules.insert(path.clone(), module);
        let a = TreeSitterAdapter(language).analyze(&source, &path)?;
        if a.syntax_error {
            graph.warnings.push(format!("Partial syntax tree: {label}"));
        }
        for def in a.definitions {
            let loc = Location {
                path: label.clone(),
                line: def.line,
                end_line: def.end_line,
            };
            let s = graph.add(
                Kind::Symbol,
                def.name.clone(),
                def.detail,
                Some(loc.clone()),
            );
            graph.link(module, s, Relation::Contains);
            graph.link(s, file, Relation::DefinedIn);
            if let Some(class) = def.entry {
                let e = graph.add(
                    Kind::Entrypoint,
                    format!("{} · {}", def.name, label),
                    format!(
                        "{}; syntax-only candidate, not a runtime reachability claim",
                        class.label()
                    ),
                    Some(loc),
                );
                let category = *entry_groups.entry(class).or_insert_with(|| {
                    let id = graph.add(Kind::EntryGroup, class.label().into(),
                        "Syntax-based grouping; public visibility does not prove external reachability.".into(), None);
                    graph.link(0, id, Relation::Contains);
                    id
                });
                let parent = if class == EntryClass::Launch {
                    category
                } else {
                    *entry_modules
                        .entry((class, label.clone()))
                        .or_insert_with(|| {
                            let id = graph.add(
                                Kind::EntryGroup,
                                label.clone(),
                                format!("{} in {label}", class.label()),
                                None,
                            );
                            graph.link(category, id, Relation::Contains);
                            id
                        })
                };
                graph.link(parent, e, Relation::Contains);
                graph.link(e, s, Relation::Exposes);
            }
        }
        imports.push((path, module, a.imports));
    }
    for (path, from, items) in imports {
        for item in items {
            if let Some(to) = resolve(root, &path, &item, &modules, &graph) {
                graph.link(from, to, Relation::Imports);
            } else {
                graph.nodes[from].detail.push_str(&format!(
                    "\nUnresolved syntax import: {}",
                    match item {
                        Import::Unresolved(ref reason) => reason.clone(),
                        _ => format!("{item:?}"),
                    }
                ));
            }
        }
    }
    Ok(graph)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rust_definitions_and_entry() {
        let a = TreeSitterAdapter(Language::Rust)
            .analyze(
                "mod foo; use crate::foo::Bar; pub struct S; fn main() {}",
                Path::new("src/main.rs"),
            )
            .unwrap();
        assert!(
            a.definitions
                .iter()
                .any(|x| x.name == "main" && x.entry == Some(EntryClass::Launch))
        );
        assert!(
            a.definitions
                .iter()
                .any(|x| x.name == "S" && x.entry == Some(EntryClass::Type))
        );
        assert_eq!(a.imports.len(), 2);
        let nested = TreeSitterAdapter(Language::Rust)
            .analyze("mod tests { use super::*; }", Path::new("src/foo.rs"))
            .unwrap();
        assert!(matches!(&nested.imports[0],Import::Unresolved(s) if s.contains("inline module")));
    }
    #[test]
    fn typescript_imports_and_entry() {
        let a = TreeSitterAdapter(Language::TypeScript)
            .analyze(
                "import { x } from './x'; export function f() { return x; } export const k = 1;",
                Path::new("index.ts"),
            )
            .unwrap();
        assert!(
            a.definitions
                .iter()
                .any(|d| d.name == "f" && d.entry == Some(EntryClass::Callable))
        );
        assert!(
            a.definitions
                .iter()
                .any(|d| d.name == "k" && d.entry == Some(EntryClass::Value))
        );
        assert!(matches!(&a.imports[0],Import::Relative(s) if s=="./x"));
    }
    #[test]
    fn relative_resolution_and_no_external_guess() {
        let mut g = Graph::new("fixture".into());
        let x = g.add(Kind::Module, "x".into(), String::new(), None);
        let foo = g.add(Kind::Module, "foo".into(), String::new(), None);
        let bar = g.add(Kind::Symbol, "Bar".into(), String::new(), None);
        g.link(foo, bar, Relation::Contains);
        let m = BTreeMap::from([
            (PathBuf::from("src/x.ts"), x),
            (PathBuf::from("src/foo.rs"), foo),
        ]);
        assert_eq!(
            resolve(
                Path::new("."),
                Path::new("src/index.ts"),
                &Import::Relative("./x.js".into()),
                &m,
                &g
            ),
            Some(1)
        );
        assert_eq!(
            resolve(
                Path::new("."),
                Path::new("src/main.rs"),
                &Import::Use("crate::foo::Bar".into()),
                &m,
                &g
            ),
            Some(2)
        );
        assert_eq!(
            resolve(
                Path::new("."),
                Path::new("src/main.rs"),
                &Import::Use("crate::foo::Missing".into()),
                &m,
                &g
            ),
            None
        );
        assert_eq!(
            resolve(
                Path::new("."),
                Path::new("src/main.rs"),
                &Import::Use("external::foo".into()),
                &m,
                &g
            ),
            None
        );
    }
}
