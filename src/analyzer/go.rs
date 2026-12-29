//! Go declarations and conservative, module-local package import candidates.
use super::{Analysis, Definition, EntryClass, Import, value};
use crate::model::{Graph, Id, Kind, Relation, SymbolKind, source_revision};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};
use tree_sitter::Node;

fn test_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.ends_with("_test.go"))
}
fn source_candidate(path: &Path) -> bool {
    !test_file(path)
        && !path.components().any(|component| {
            let name = component.as_os_str().to_string_lossy();
            name.starts_with(['.', '_']) || matches!(name.as_ref(), "vendor" | "testdata")
        })
}

/// Keep Go imports at package/directory granularity rather than choosing a
/// random file. Root and top-level src are flattened by the common map.
pub(super) fn package_parent(
    graph: &mut Graph,
    path: &Path,
    parent: Id,
    groups: &mut BTreeMap<PathBuf, Id>,
) -> Id {
    let dir = path.parent().unwrap_or(Path::new(""));
    if parent != 0 {
        groups.insert(dir.to_owned(), parent);
        return parent;
    }
    *groups.entry(dir.to_owned()).or_insert_with(|| {
        let label = if dir.as_os_str().is_empty() {
            "Go root package".into()
        } else {
            format!("Go package · {}", dir.display())
        };
        let id = graph.add(
            Kind::Module,
            label,
            format!("Go source directory: {}", dir.display()),
            None,
        );
        graph.link(0, id, Relation::Contains);
        id
    })
}
fn exported(name: &str) -> bool {
    name.chars().next().is_some_and(char::is_uppercase)
}
fn valid_import(s: &str) -> bool {
    !s.is_empty()
        && s.split('/').all(|p| {
            !p.is_empty()
                && p != "."
                && p != ".."
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~'))
        })
}
fn literal(s: &str) -> Option<&str> {
    // Escaped or non-standard spellings are not guessed.
    let s = s
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| s.strip_prefix('`').and_then(|s| s.strip_suffix('`')))?;
    valid_import(s).then_some(s)
}
fn add(
    result: &mut Analysis,
    n: Node<'_>,
    name: Node<'_>,
    source: &str,
    entry: Option<EntryClass>,
    detail: String,
) {
    let name = value(name, source);
    if name == "_" || name.is_empty() {
        return;
    }
    result.definitions.push(Definition {
        name: name.to_owned(),
        kind: SymbolKind::Other,
        qualified_class: None,
        detail,
        line: n.start_position().row + 1,
        end_line: n.end_position().row + 1,
        entry,
    });
}
fn empty_params(node: Node<'_>) -> bool {
    node.named_children(&mut node.walk())
        .all(|n| n.kind() == "comment")
}

pub(super) fn analyze(root: Node<'_>, source: &str, path: &Path) -> Analysis {
    let package = root
        .named_children(&mut root.walk())
        .find(|n| n.kind() == "package_clause")
        .and_then(|n| n.named_child(0))
        .filter(|n| n.kind() == "package_identifier")
        .map(|n| value(n, source).to_owned());
    let mut result = Analysis {
        syntax_error: root.has_error(),
        go_package: if root.has_error() {
            None
        } else {
            package.clone()
        },
        ..Default::default()
    };
    let candidate = source_candidate(path);
    for n in root.named_children(&mut root.walk()) {
        match n.kind() {
            "function_declaration" | "method_declaration" => {
                if let Some(name) = n.child_by_field_name("name") {
                    let launch = n.kind() == "function_declaration"
                        && value(name, source) == "main"
                        && package.as_deref() == Some("main")
                        && candidate
                        && !n.has_error()
                        && n.child_by_field_name("parameters")
                            .is_some_and(empty_params)
                        && n.child_by_field_name("result").is_none()
                        && n.child_by_field_name("type_parameters").is_none()
                        && n.child_by_field_name("body").is_some();
                    let entry = if launch {
                        Some(EntryClass::Launch)
                    } else if candidate && exported(value(name, source)) {
                        Some(EntryClass::Callable)
                    } else {
                        None
                    };
                    let detail = n.child_by_field_name("receiver").map_or_else(
                        || n.kind().to_owned(),
                        |r| format!("method · {}", value(r, source)),
                    );
                    add(&mut result, n, name, source, entry, detail);
                }
            }
            "type_declaration" | "const_declaration" | "var_declaration" => {
                let mut stack = vec![n];
                while let Some(spec) = stack.pop() {
                    let class = match spec.kind() {
                        "type_spec" | "type_alias" => Some(EntryClass::Type),
                        "const_spec" | "var_spec" => Some(EntryClass::Value),
                        _ => None,
                    };
                    if let Some(class) = class {
                        for name in spec
                            .children_by_field_name("name", &mut spec.walk())
                            .filter(|n| n.is_named())
                        {
                            let entry =
                                (candidate && exported(value(name, source))).then_some(class);
                            let detail = spec.child_by_field_name("type").map_or_else(
                                || spec.kind().to_owned(),
                                |ty| format!("{} · {}", spec.kind(), ty.kind()),
                            );
                            add(&mut result, spec, name, source, entry, detail);
                        }
                    } else {
                        // Declaration wrappers only, not local variables or nested types.
                        let children: Vec<_> = spec.named_children(&mut spec.walk()).collect();
                        stack.extend(children.into_iter().rev());
                    }
                }
            }
            "import_declaration" => {
                let mut stack = vec![n];
                while let Some(spec) = stack.pop() {
                    if spec.kind() == "import_spec" {
                        if let Some(path) = spec.child_by_field_name("path") {
                            let text = value(path, source);
                            result.imports.push(literal(text).map_or_else(
                                || Import::Unresolved(format!("Go import {text}")),
                                |s| Import::Go(s.to_owned()),
                            ));
                        }
                    } else {
                        let children: Vec<_> = spec.named_children(&mut spec.walk()).collect();
                        stack.extend(children.into_iter().rev());
                    }
                }
            }
            _ => {}
        }
    }
    result
}

/// The module directive is a single literal token. Do not evaluate go.work,
/// replace, build tags, GOPATH, downloaded modules or external commands.
fn module_path(source: &str) -> Option<String> {
    let mut path = None;
    let mut block = false;
    for line in source.lines() {
        let line = line.split("//").next()?.trim();
        if line.is_empty() {
            continue;
        }
        if block {
            if line == ")" {
                block = false;
            }
            continue;
        }
        if line.ends_with('(') {
            block = true;
            continue;
        }
        let mut words = line.split_whitespace();
        if words.next() != Some("module") {
            continue;
        }
        let raw = words.next()?;
        if words.next().is_some() || path.is_some() {
            return None;
        }
        let name = literal(raw).or_else(|| valid_import(raw).then_some(raw))?;
        path = Some(name.to_owned());
    }
    if block { None } else { path }
}

pub(super) struct Packages {
    manifests: BTreeMap<PathBuf, Option<String>>,
    directories: BTreeMap<PathBuf, BTreeSet<Option<String>>>,
}
impl Packages {
    pub(super) fn discover(
        root: &Path,
        paths: Vec<PathBuf>,
        facts: &BTreeMap<PathBuf, Option<String>>,
        graph: &mut Graph,
    ) -> Self {
        let mut manifests = BTreeMap::new();
        if facts.is_empty() {
            return Self {
                manifests,
                directories: BTreeMap::new(),
            };
        }
        for abs in paths {
            let Ok(relative) = abs.strip_prefix(root) else {
                continue;
            };
            let Some(dir) = relative.parent() else {
                continue;
            };
            let value = super::catalog::read_source(&abs, relative, &mut graph.warnings).and_then(
                |source| {
                    graph.source_revisions.insert(
                        relative.to_string_lossy().into_owned(),
                        source_revision(&source),
                    );
                    module_path(&source)
                },
            );
            manifests.insert(dir.to_owned(), value);
        }
        let mut directories = BTreeMap::<PathBuf, BTreeSet<Option<String>>>::new();
        for (path, package) in facts {
            if !source_candidate(path) {
                continue;
            }
            if let Some(dir) = path.parent() {
                directories
                    .entry(dir.to_owned())
                    .or_default()
                    .insert(package.clone());
            }
        }
        Self {
            manifests,
            directories,
        }
    }
    fn enclosing(&self, root: &Path, dir: &Path) -> Option<(&Path, &str)> {
        for ancestor in dir.ancestors() {
            if let Some((key, path)) = self.manifests.get_key_value(ancestor) {
                return Some((key, path.as_deref()?));
            }
            // An unindexed nested go.mod is still a boundary; never follow a symlink.
            match root.join(ancestor).join("go.mod").symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                _ => return None,
            }
        }
        None
    }
    pub(super) fn annotate(&self, root: &Path, groups: &BTreeMap<PathBuf, Id>, graph: &mut Graph) {
        for (directory, names) in &self.directories {
            if names.len() != 1 {
                continue;
            }
            let Some(name) = names.first().and_then(Option::as_deref) else {
                continue;
            };
            let Some((module, prefix)) = self.enclosing(root, directory) else {
                continue;
            };
            let Some(id) = groups.get(directory) else {
                continue;
            };
            let Ok(relative) = directory.strip_prefix(module) else {
                continue;
            };
            let import = if relative.as_os_str().is_empty() {
                prefix.to_owned()
            } else {
                format!("{prefix}/{}", relative.display())
            };
            graph.append_module_detail(
                *id,
                &format!(
                    "\nGo package: {name} · {import} · module declaration: {}",
                    module.join("go.mod").display()
                ),
            );
        }
    }
    pub(super) fn resolve(
        &self,
        root: &Path,
        from: &Path,
        import: &str,
        groups: &BTreeMap<PathBuf, Id>,
    ) -> Option<Id> {
        let (module_dir, name) = self.enclosing(root, from.parent()?)?;
        let suffix = if import == name {
            ""
        } else {
            import.strip_prefix(name)?.strip_prefix('/')?
        };
        let target = module_dir.join(suffix);
        // A nested module is not part of the importing module.
        if self.enclosing(root, &target)?.0 != module_dir {
            return None;
        }
        let packages = self.directories.get(&target)?;
        let package = packages.first()?.as_deref()?;
        if packages.len() != 1 || package == "main" {
            return None;
        }
        groups.get(&target).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_module_directive() {
        assert_eq!(
            module_path("module example.com/demo\nrequire (\nother v1.0.0\n)\n").as_deref(),
            Some("example.com/demo")
        );
        assert_eq!(
            module_path("go 1.24\nmodule \"example.com/demo\" // comment\n").as_deref(),
            Some("example.com/demo")
        );
        assert_eq!(
            module_path("module example.com/demo\nmodule example.com/other"),
            None
        );
        assert_eq!(module_path("module ../outside"), None);
        assert_eq!(module_path("require (\nmodule example.com/demo\n)"), None);
        assert_eq!(module_path("module example.com/demo\nrequire ("), None);
    }
}
