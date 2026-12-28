mod dart;
mod interface;
mod manifest;
mod native_languages;
mod python;

use crate::model::{Graph, Id, Kind, Location, Relation, SymbolKind, source_revision};
use std::{
    collections::BTreeMap,
    error::Error,
    fs,
    path::{Component, Path, PathBuf},
};
use tree_sitter::{Node, Parser};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Language {
    Rust,
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Swift,
    Kotlin,
    Dart,
}
impl Language {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::TypeScript | Self::Tsx => "TypeScript",
            Self::JavaScript => "JavaScript",
            Self::Python => "Python",
            Self::Swift => "Swift",
            Self::Kotlin => "Kotlin",
            Self::Dart => "Dart",
        }
    }
    fn is_ecma(self) -> bool {
        matches!(self, Self::JavaScript | Self::TypeScript | Self::Tsx)
    }
    pub(crate) fn from_path(p: &Path) -> Option<Self> {
        match p.extension()?.to_str()? {
            "rs" => Some(Self::Rust),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "py" => Some(Self::Python),
            "swift" => Some(Self::Swift),
            "kt" | "kts" => Some(Self::Kotlin),
            "dart" => Some(Self::Dart),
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
    qualified_classes: BTreeMap<usize, String>,
    android_namespace: Option<(String, usize)>,
    dart: dart::Facts,
    interfaces: interface::Facts,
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
        detail: format!("{} · syntactic export", rhs.kind()),
        line: n.start_position().row + 1,
        end_line: n.end_position().row + 1,
        entry: Some(EntryClass::for_kind(rhs.kind())),
    })
}
impl LanguageAdapter for TreeSitterAdapter {
    fn analyze(&self, source: &str, path: &Path) -> Result<Analysis, Box<dyn Error>> {
        let mut parser = Parser::new();
        let grammar = match self.0 {
            Language::Rust => tree_sitter_rust::LANGUAGE.into(),
            Language::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Language::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Language::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Language::Python => tree_sitter_python::LANGUAGE.into(),
            Language::Swift => tree_sitter_swift::LANGUAGE.into(),
            Language::Kotlin => tree_sitter_kotlin_ng::LANGUAGE.into(),
            Language::Dart => tree_sitter_dart::LANGUAGE.into(),
        };
        parser.set_language(&grammar)?;
        let tree = parser
            .parse(source, None)
            .ok_or("parser returned no tree")?;
        let mut result = Analysis {
            syntax_error: tree.root_node().has_error(),
            ..Default::default()
        };
        if self.0 == Language::Python {
            return Ok(python::analyze(tree.root_node(), source, path));
        }
        if self.0 == Language::Dart {
            return Ok(dart::analyze(tree.root_node(), source)?);
        }
        if matches!(self.0, Language::Swift | Language::Kotlin) {
            return Ok(native_languages::analyze(
                self.0,
                tree.root_node(),
                source,
                path,
            ));
        }
        let exported = if self.0.is_ecma() {
            ecma_exports(tree.root_node(), source)
        } else {
            Default::default()
        };
        result.interfaces = interface::collect(self.0, tree.root_node(), source, path);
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
            if self.0.is_ecma() {
                if kind == "call_expression" {
                    if let Some(import) = ecma_call_import(n, source) {
                        result.imports.push(import);
                    }
                } else if let Some(def) = ecma_export_definition(n, source) {
                    result.definitions.push(def);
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
                    let top = n.parent().is_some_and(|p| {
                        p.kind() == "program"
                            || (variable && p.parent().is_some_and(|q| q.kind() == "program"))
                    });
                    let explicit = n.parent().is_some_and(|p| {
                        p.kind() == "export_statement"
                            || (variable
                                && p.parent().is_some_and(|q| q.kind() == "export_statement"))
                    });
                    (explicit || (top && exported.contains(&name))).then(|| {
                        if variable {
                            n.child_by_field_name("value")
                                .map(|v| EntryClass::for_kind(v.kind()))
                                .unwrap_or(EntryClass::Value)
                        } else {
                            EntryClass::for_kind(kind)
                        }
                    })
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
        Import::Unresolved(_) | Import::Kotlin(_) | Import::Dart(_) => None,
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
                Some(
                    ".git"
                        | "target"
                        | "node_modules"
                        | "dist"
                        | "build"
                        | ".cande-cache"
                        | ".dart_tool"
                        | ".pub-cache"
                        | ".venv"
                        | "venv"
                        | "__pycache__"
                        | "site-packages"
                        | ".tox"
                        | ".nox"
                        | ".pytest_cache"
                )
            )
        });
    let mut paths = Vec::new();
    let mut manifests = Vec::new();
    let mut pubspecs = Vec::new();
    for entry in builder.build() {
        match entry {
            Ok(e)
                if e.file_type().is_some_and(|f| f.is_file())
                    && Language::from_path(e.path()).is_some() =>
            {
                paths.push(e.into_path())
            }
            Ok(e)
                if e.file_type().is_some_and(|f| f.is_file())
                    && manifest::is_manifest(e.path()) =>
            {
                manifests.push(e.into_path())
            }
            Ok(e)
                if e.file_type().is_some_and(|f| f.is_file())
                    && e.file_name() == "pubspec.yaml" =>
            {
                pubspecs.push(e.into_path())
            }
            Err(e) => graph.warnings.push(e.to_string()),
            _ => {}
        }
    }
    paths.sort();
    let mut modules = BTreeMap::new();
    let mut groups = BTreeMap::new();
    let mut imports = Vec::new();
    let mut interface_facts = BTreeMap::new();
    let mut dart_facts = BTreeMap::new();
    let mut qualified = BTreeMap::<String, Vec<Id>>::new();
    let mut classes = BTreeMap::<String, Vec<Id>>::new();
    let mut namespaces = BTreeMap::<PathBuf, (String, usize)>::new();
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
        interface_facts.insert(path.clone(), a.interfaces);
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
        for (index, def) in a.definitions.into_iter().enumerate() {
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
            graph.nodes[s].symbol_kind = Some(def.kind);
            if let Some(name) = a.qualified_classes.get(&index) {
                classes.entry(name.clone()).or_default().push(s);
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
    for (path, from, items) in imports {
        for item in items {
            let target = match &item {
                Import::Dart(uri) => dart::resolve(&path, uri, &dart_packages, &modules),
                Import::Kotlin(name) => qualified
                    .get(name)
                    .filter(|ids| ids.len() == 1)
                    .and_then(|ids| ids.first().copied()),
                _ => resolve(root, &path, &item, &modules, &graph),
            };
            if let Some(to) = target {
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
    use super::*;
    #[test]
    fn flutter_launch_keeps_main_as_primary_target() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/flutter-primary");
        let graph = index(&root).unwrap();
        let entry = graph
            .nodes
            .iter()
            .find(|n| n.kind == Kind::Entrypoint && n.name.starts_with("Flutter ·"))
            .unwrap();
        let links = graph.outgoing(entry.id, Relation::Exposes);
        assert_eq!(links.len(), 2);
        assert_eq!(graph.nodes[links[0]].name, "Wrapper");
        let module = graph.module_for(entry.id).unwrap();
        assert_eq!(
            graph.nodes[module].location.as_ref().unwrap().path,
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
