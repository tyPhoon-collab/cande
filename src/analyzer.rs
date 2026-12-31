mod catalog;
mod dart;
mod ecma;
mod go;
mod interface;
mod manifest;
mod native_languages;
mod python;
mod rust;

use crate::language::Language;
use crate::model::{Graph, Id, Kind, Location, Relation, SymbolKind, source_revision};
use std::{
    collections::BTreeMap,
    error::Error,
    path::{Component, Path, PathBuf},
};
use tree_sitter::{Node, Parser};

/// Stable repository-relative labels shared by JSON, graph evidence, and Git paths.
/// Only translate the platform separator: a literal backslash is valid on Unix.
fn path_label(path: &Path) -> String {
    let label = path.to_string_lossy();
    if std::path::MAIN_SEPARATOR == '/' {
        label.into_owned()
    } else {
        label.replace(std::path::MAIN_SEPARATOR, "/")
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
            Self::Launch => crate::model::LAUNCH_GROUP_LABEL,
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
            | "method_definition"
            | "function_definition"
            | "function_expression"
            | "generator_function"
            | "arrow_function" => Self::Callable,
            "struct_item"
            | "enum_item"
            | "trait_item"
            | "type_item"
            | "class_declaration"
            | "interface_declaration"
            | "type_alias_declaration"
            | "enum_declaration"
            | "class"
            | "class_definition" => Self::Type,
            "mod_item" => Self::Module,
            _ => Self::Value,
        }
    }
}
#[derive(Debug)]
struct Definition {
    name: String,
    kind: SymbolKind,
    qualified_class: Option<String>,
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
    Kotlin(String),
    Dart(String),
    Go(String),
    Python {
        module: String,
        member: Option<String>,
    },
}
#[derive(Default)]
struct Analysis {
    definitions: Vec<Definition>,
    imports: Vec<Import>,
    syntax_error: bool,
    qualified_names: Vec<String>,
    android_namespace: Option<(String, usize)>,
    dart: dart::Facts,
    go_package: Option<String>,
    interfaces: interface::Facts,
}
trait LanguageAdapter {
    fn analyze(&self, source: &str, path: &Path) -> Result<Analysis, Box<dyn Error>>;
}
struct TreeSitterAdapter(Language);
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
impl LanguageAdapter for TreeSitterAdapter {
    fn analyze(&self, source: &str, path: &Path) -> Result<Analysis, Box<dyn Error>> {
        let mut parser = Parser::new();
        let grammar = self.0.grammar();
        parser.set_language(&grammar)?;
        let tree = parser
            .parse(source, None)
            .ok_or("parser returned no tree")?;
        let root = tree.root_node();
        match self.0 {
            Language::Rust => Ok(rust::analyze(root, source, path)),
            Language::TypeScript | Language::Tsx | Language::JavaScript => {
                Ok(ecma::analyze(self.0, root, source, path))
            }
            Language::Python => Ok(python::analyze(root, source, path)),
            Language::Dart => Ok(dart::analyze(root, source)?),
            Language::Go => Ok(go::analyze(root, source, path)),
            Language::Swift | Language::Kotlin => {
                Ok(native_languages::analyze(self.0, root, source, path))
            }
        }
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
        for ext in ["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"] {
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
            .filter(|p| rust || Language::from_path(p).is_some_and(Language::is_ecma))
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
        Import::Unresolved(_) | Import::Kotlin(_) | Import::Dart(_) | Import::Go(_) => None,
        Import::Relative(s) => {
            let base = normalize(&path.parent().unwrap_or(Path::new("")).join(s));
            if Language::from_path(&base).is_some_and(Language::is_ecma)
                && let Some(id) = modules.get(&base)
            {
                return Some(*id);
            }
            lookup(&base, false)
        }
        Import::Python { module, member } => {
            python::resolve(path, module, member.as_deref(), modules, graph)
        }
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
                    .any(|&n| {
                        graph.nodes()[n].kind == Kind::Symbol && graph.nodes()[n].name == name
                    })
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
                format!("Source directory group: {}", path_label(&prefix)),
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
    let catalog::Catalog {
        paths,
        manifests,
        pubspecs,
        go_mods,
    } = catalog::discover(root, &mut graph.warnings);
    let mut modules = BTreeMap::new();
    let mut groups = BTreeMap::new();
    let mut imports = Vec::new();
    let mut interface_facts = BTreeMap::new();
    let mut dart_facts = BTreeMap::new();
    let mut go_facts = BTreeMap::new();
    let mut go_groups = BTreeMap::new();
    let mut qualified = BTreeMap::<String, Vec<Id>>::new();
    let mut classes = BTreeMap::<String, Vec<Id>>::new();
    let mut namespaces = BTreeMap::<PathBuf, (String, usize)>::new();
    for abs in paths {
        let path = abs.strip_prefix(root)?.to_owned();
        let language = Language::from_path(&path).unwrap();
        let Some(source) = catalog::read_source(&abs, &path, &mut graph.warnings) else {
            continue;
        };
        let label = path_label(&path);
        graph
            .source_revisions
            .insert(label.clone(), source_revision(&source));
        let location = Location {
            path: label.clone(),
            line: 1,
            end_line: source.lines().count().max(1),
        };
        let parent = module_group(&mut graph, &mut groups, &path);
        let parent = if language == Language::Go {
            go::package_parent(&mut graph, &path, parent, &mut go_groups)
        } else {
            parent
        };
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
        interface_facts.insert(path.clone(), a.interfaces);
        if language == Language::Go {
            go_facts.insert(path.clone(), a.go_package);
        }
        if language == Language::Dart {
            dart_facts.insert(path.clone(), a.dart);
        }
        for name in a.qualified_names {
            let ids = qualified.entry(name).or_default();
            if !ids.contains(&module) {
                ids.push(module);
            }
        }
        if let Some(namespace) = a.android_namespace {
            namespaces.insert(path.clone(), namespace);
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
            graph.set_symbol_kind(s, def.kind);
            if let Some(name) = def.qualified_class {
                classes.entry(name).or_default().push(s);
            }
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
                graph.set_entry_target(e, s);
            }
        }
        imports.push((path, module, a.imports));
    }
    let dart_packages = dart::packages(root, pubspecs, &mut graph);
    let go_packages = go::Packages::discover(root, go_mods, &go_facts, &mut graph);
    go_packages.annotate(root, &go_groups, &mut graph);
    for (path, from, items) in imports {
        for item in items {
            let target = match &item {
                Import::Dart(uri) => dart::resolve(&path, uri, &dart_packages, &modules),
                Import::Go(import) => go_packages.resolve(root, &path, import, &go_groups),
                Import::Kotlin(name) => qualified
                    .get(name)
                    .filter(|ids| ids.len() == 1)
                    .and_then(|ids| ids.first().copied()),
                _ => resolve(root, &path, &item, &modules, &graph),
            };
            if let Some(to) = target {
                graph.link(from, to, Relation::Imports);
            } else {
                graph.append_module_detail(
                    from,
                    &format!(
                        "\nUnresolved syntax import: {}",
                        match item {
                            Import::Unresolved(ref reason) => reason.clone(),
                            _ => format!("{item:?}"),
                        }
                    ),
                );
            }
        }
    }
    manifest::index(
        root,
        manifests,
        &modules,
        &classes,
        &namespaces,
        &mut graph,
        &mut entry_groups,
    );
    interface::index(root, interface_facts, &modules, &mut graph);
    dart::index(
        dart_facts,
        &dart_packages,
        &modules,
        &mut graph,
        &entry_groups,
    );
    Ok(graph)
}
#[cfg(test)]
mod tests {
    #[test]
    fn portable_source_path_labels() {
        let relative = std::path::Path::new("src").join("nested").join("main.rs");
        assert_eq!(super::path_label(&relative), "src/nested/main.rs");
        #[cfg(unix)]
        assert_eq!(
            super::path_label(std::path::Path::new(r"src/a\b.rs")),
            r"src/a\b.rs"
        );
    }

    use super::*;
    #[test]
    fn flutter_launch_keeps_main_as_primary_target() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/flutter-primary");
        let graph = index(&root).unwrap();
        let entry = graph
            .nodes()
            .iter()
            .find(|n| n.kind == Kind::Entrypoint && n.name.starts_with("Flutter ·"))
            .unwrap();
        let links = graph.outgoing(entry.id, Relation::Exposes);
        assert_eq!(links.len(), 2);
        assert_eq!(graph.nodes()[links[0]].name, "Wrapper");
        let module = graph.module_for(entry.id).unwrap();
        assert_eq!(
            graph.nodes()[module].location.as_ref().unwrap().path,
            "main.dart"
        );
    }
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
