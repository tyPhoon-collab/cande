//! Configuration-backed entry discovery. Providers emit the same candidate
//! and evidence model; they never execute scripts or inspect generated output.
mod android;
use super::{EntryClass, Language};
use crate::model::{Evidence, Graph, Id, Kind, Location, Relation, source_revision};
use serde_json::Value as Json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
};
use toml::Value as Toml;

pub(super) fn is_manifest(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    matches!(
        name,
        "package.json" | "Cargo.toml" | "pyproject.toml" | "tsconfig.json" | "AndroidManifest.xml"
    )
}

struct Config<'a> {
    path: &'a Path,
    text: &'a str,
}
impl Config<'_> {
    fn dir(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new(""))
    }
    fn evidence(&self, field: &str, key: &str, value: &str) -> Evidence {
        let quoted = serde_json::to_string(key).unwrap_or_default();
        let lines: Vec<_> = self
            .text
            .lines()
            .enumerate()
            .filter(|(_, l)| {
                if self.path.extension().is_some_and(|x| x == "json") {
                    l.match_indices(&quoted)
                        .any(|(i, _)| l[i + quoted.len()..].trim_start().starts_with(':'))
                } else {
                    let l = l.trim_start();
                    l.strip_prefix(key)
                        .or_else(|| l.strip_prefix(&quoted))
                        .is_some_and(|r| r.trim_start().starts_with('='))
                }
            })
            .map(|(i, _)| i + 1)
            .collect();
        let line = if lines.len() == 1 {
            Some(lines[0])
        } else if self.path.extension().is_some_and(|x| x == "toml") {
            let matching: Vec<_> = lines
                .into_iter()
                .filter(|&n| {
                    self.text
                        .lines()
                        .nth(n - 1)
                        .and_then(|l| toml::from_str::<Toml>(l).ok())
                        .and_then(|t| t.get(key).and_then(Toml::as_str).map(str::to_owned))
                        .is_some_and(|v| v == value)
                })
                .collect();
            if matching.len() == 1 {
                Some(matching[0])
            } else {
                None
            }
        } else {
            None
        };
        Evidence {
            path: self.path.to_string_lossy().into_owned(),
            line,
            field: field.into(),
            value: value.into(),
        }
    }
}
struct Context<'a> {
    configs: &'a BTreeMap<PathBuf, String>,
    modules: &'a BTreeMap<PathBuf, Id>,
    graph: &'a Graph,
    classes: &'a BTreeMap<String, Vec<Id>>,
    namespaces: &'a BTreeMap<PathBuf, (String, usize)>,
}
struct Candidate {
    title: String,
    detail: String,
    target: Option<Id>,
    evidence: Vec<Evidence>,
}
trait LaunchProvider {
    fn filename(&self) -> &'static str;
    fn discover(&self, config: Config<'_>, ctx: &Context<'_>) -> Result<Vec<Candidate>, String>;
}
fn path_in_project(base: &Path, relative: &str) -> Option<PathBuf> {
    let mut result = base.to_owned();
    for c in Path::new(relative).components() {
        match c {
            Component::Normal(n) => result.push(n),
            Component::CurDir => {}
            Component::ParentDir => {
                if !result.pop() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some(result)
}
fn unique(ids: impl IntoIterator<Item = Id>) -> Option<Id> {
    let ids: BTreeSet<_> = ids.into_iter().collect();
    if ids.len() == 1 {
        ids.first().copied()
    } else {
        None
    }
}
fn symbol(ctx: &Context<'_>, module: Id, name: &str) -> Option<Id> {
    unique(
        ctx.graph
            .outgoing(module, Relation::Contains)
            .into_iter()
            .filter(|&i| {
                ctx.graph.nodes[i].kind == Kind::Symbol && ctx.graph.nodes[i].name == name
            }),
    )
}
fn js_module(ctx: &Context<'_>, path: &Path) -> Option<Id> {
    if Language::from_path(path).is_some_and(Language::is_ecma) {
        ctx.modules.get(path).copied()
    } else {
        None
    }
}

// TSConfig JSON permits comments and trailing commas. Preserve string bytes
// and line layout; only erase actual comments/commas outside quoted strings.
fn jsonc(src: &str) -> Result<Json, serde_json::Error> {
    let mut bytes = src.as_bytes().to_vec();
    let mut i = 0;
    let mut string = false;
    while i < bytes.len() {
        if string {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                string = false;
            }
        } else if bytes[i] == b'"' {
            string = true;
        } else if bytes[i..].starts_with(b"//") {
            while i < bytes.len() && bytes[i] != b'\n' {
                bytes[i] = b' ';
                i += 1;
            }
            continue;
        } else if bytes[i..].starts_with(b"/*") {
            let start = i;
            i += 2;
            while i + 1 < bytes.len() && !bytes[i..].starts_with(b"*/") {
                i += 1;
            }
            if i + 1 >= bytes.len() {
                return serde_json::from_str(src);
            }
            i += 2;
            for b in &mut bytes[start..i] {
                if *b != b'\n' && *b != b'\r' {
                    *b = b' ';
                }
            }
            continue;
        }
        i += 1;
    }
    i = 0;
    string = false;
    while i < bytes.len() {
        if string {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                string = false;
            }
        } else if bytes[i] == b'"' {
            string = true;
        } else if bytes[i] == b','
            && bytes[i + 1..]
                .iter()
                .find(|b| !b.is_ascii_whitespace())
                .is_some_and(|b| matches!(b, b']' | b'}'))
        {
            bytes[i] = b' ';
        }
        i += 1;
    }
    serde_json::from_slice(&bytes)
}
fn js_target(ctx: &Context<'_>, dir: &Path, raw: &str) -> (Option<Id>, Vec<Evidence>) {
    let Some(path) = path_in_project(dir, raw) else {
        return (None, vec![]);
    };
    if let Some(id) = js_module(ctx, &path) {
        return (Some(id), vec![]);
    }
    if path.extension().is_none() {
        let candidates = ["js", "mjs", "cjs", "ts", "tsx", "jsx"]
            .into_iter()
            .flat_map(|ext| [path.with_extension(ext), path.join(format!("index.{ext}"))]);
        if let Some(id) = unique(candidates.filter_map(|p| js_module(ctx, &p))) {
            return (Some(id), vec![]);
        }
    }
    // A direct, explicit tsc rootDir/outDir mapping, not a claim that
    // compilation ran or that an arbitrary bundler has this output layout.
    let cfg_path = dir.join("tsconfig.json");
    let Some(src) = ctx.configs.get(&cfg_path) else {
        return (None, vec![]);
    };
    let config = Config {
        path: &cfg_path,
        text: src,
    };
    let Ok(j) = jsonc(src) else {
        return (None, vec![]);
    };
    let opts = &j["compilerOptions"];
    if j.get("extends").is_some()
        || opts["noEmit"] == true
        || opts["emitDeclarationOnly"] == true
        || opts.get("outFile").is_some()
    {
        return (None, vec![]);
    }
    let Some(root_dir) = opts["rootDir"].as_str() else {
        return (None, vec![]);
    };
    let Some(out_dir) = opts["outDir"].as_str() else {
        return (None, vec![]);
    };
    let Some(out) = path_in_project(dir, out_dir) else {
        return (None, vec![]);
    };
    let Some(root) = path_in_project(dir, root_dir) else {
        return (None, vec![]);
    };
    let Ok(rel) = path.strip_prefix(out) else {
        return (None, vec![]);
    };
    let base = root.join(rel);
    let exts: &[&str] = match base.extension().and_then(|s| s.to_str()) {
        Some("js") => &["ts", "tsx", "js", "jsx"],
        Some("mjs") => &["mts", "mjs"],
        Some("cjs") => &["cts", "cjs"],
        Some("jsx") => &["tsx", "jsx"],
        _ => &[],
    };
    let id = unique(exts.iter().filter_map(|e| {
        if matches!(*e, "js" | "jsx" | "mjs" | "cjs") && opts["allowJs"] != true {
            return None;
        }
        // JSX preserve emits .jsx for TSX, not .js.
        if *e == "tsx" && base.extension().is_some_and(|x| x == "js") && opts["jsx"] == "preserve" {
            return None;
        }
        if base.extension().is_some_and(|x| x == "jsx") && *e == "tsx" && opts["jsx"] != "preserve"
        {
            return None;
        }
        let p = base.with_extension(e);
        if let Some(files) = j["files"].as_array()
            && !files
                .iter()
                .filter_map(Json::as_str)
                .filter_map(|f| path_in_project(dir, f))
                .any(|f| f == p)
        {
            return None;
        }
        js_module(ctx, &p)
    }));
    if id.is_some() {
        (
            id,
            vec![
                config.evidence("compilerOptions.rootDir", "rootDir", root_dir),
                config.evidence("compilerOptions.outDir", "outDir", out_dir),
            ],
        )
    } else {
        (None, vec![])
    }
}

struct Package;
impl LaunchProvider for Package {
    fn filename(&self) -> &'static str {
        "package.json"
    }
    fn discover(&self, c: Config<'_>, ctx: &Context<'_>) -> Result<Vec<Candidate>, String> {
        let j: Json = serde_json::from_str(c.text).map_err(|e| e.to_string())?;
        let name = j["name"].as_str().unwrap_or_else(|| {
            c.dir()
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("package")
        });
        let mut entries = Vec::new();
        let main = j["main"].as_str();
        let start = j["scripts"]["start"].as_str();
        let electron = start.is_some_and(|s| s.split_whitespace().eq(["electron", "."]));
        if let Some(raw) = main {
            let (target, extra) = js_target(ctx, c.dir(), raw);
            let mut evidence = vec![c.evidence("main", "main", raw)];
            if electron {
                evidence.push(c.evidence("scripts.start", "start", start.unwrap()));
            }
            evidence.extend(extra);
            entries.push(Candidate {
                title: format!(
                    "{name} · {}",
                    if electron {
                        "Electron start"
                    } else {
                        "package main"
                    }
                ),
                detail: if electron {
                    "Electron startup manifest".into()
                } else {
                    "Package module entry; not necessarily executable".into()
                },
                target,
                evidence,
            });
        }
        let mut bin = Vec::new();
        if let Some(raw) = j["bin"].as_str() {
            bin.push((name, raw, "bin".to_owned()));
        }
        if let Some(items) = j["bin"].as_object() {
            for (label, raw) in items {
                if let Some(raw) = raw.as_str() {
                    bin.push((label, raw, format!("bin.{label}")));
                }
            }
        }
        for (label, raw, field) in bin {
            let (target, extra) = js_target(ctx, c.dir(), raw);
            let key = field.rsplit('.').next().unwrap_or("bin");
            let mut evidence = vec![c.evidence(&field, key, raw)];
            evidence.extend(extra);
            entries.push(Candidate {
                title: format!("{name} · bin {label}"),
                detail: "Declared package executable".into(),
                target,
                evidence,
            });
        }
        for label in ["start", "dev", "serve"] {
            let Some(script) = j["scripts"][label].as_str() else {
                continue;
            };
            // Recognize simple interpreter + literal source path only.
            // Do not run commands, expand shell syntax, or infer wrappers.
            let mut parts = script.split_whitespace();
            let Some(cmd) = parts.next() else {
                continue;
            };
            if !matches!(cmd, "node" | "tsx" | "ts-node" | "bun") {
                continue;
            }
            let Some(raw) = parts.next() else {
                continue;
            };
            if parts.next().is_some()
                || raw.starts_with('-')
                || raw.chars().any(|c| "&;|$<>*\"'".contains(c))
            {
                continue;
            }
            let (target, extra) = js_target(ctx, c.dir(), raw);
            let mut evidence = vec![c.evidence(&format!("scripts.{label}"), label, script)];
            evidence.extend(extra);
            entries.push(Candidate {
                title: format!("{name} · {label}"),
                detail: "Literal interpreter script candidate".into(),
                target,
                evidence,
            });
        }
        Ok(entries)
    }
}
struct Cargo;
impl LaunchProvider for Cargo {
    fn filename(&self) -> &'static str {
        "Cargo.toml"
    }
    fn discover(&self, c: Config<'_>, ctx: &Context<'_>) -> Result<Vec<Candidate>, String> {
        let t: Toml = toml::from_str(c.text).map_err(|e| e.to_string())?;
        let package = t.get("package");
        let package_name = package
            .and_then(|p| p.get("name"))
            .and_then(Toml::as_str)
            .unwrap_or("cargo");
        let mut entries = Vec::new();
        if let Some(bins) = t.get("bin").and_then(Toml::as_array) {
            for bin in bins {
                let label = bin
                    .get("name")
                    .and_then(Toml::as_str)
                    .unwrap_or(package_name);
                let path = bin.get("path").and_then(Toml::as_str);
                let candidates = if let Some(path) = path {
                    vec![path.to_owned()]
                } else {
                    let mut paths = vec![
                        format!("src/bin/{label}.rs"),
                        format!("src/bin/{label}/main.rs"),
                    ];
                    if label == package_name {
                        paths.push("src/main.rs".into());
                    }
                    paths
                };
                let target = unique(
                    candidates
                        .iter()
                        .filter_map(|p| path_in_project(c.dir(), p))
                        .filter_map(|p| ctx.modules.get(&p).copied()),
                )
                .map(|m| symbol(ctx, m, "main").unwrap_or(m));
                let mut evidence = vec![c.evidence("bin.name", "name", label)];
                if let Some(path) = path {
                    evidence.push(c.evidence("bin.path", "path", path));
                }
                if package
                    .and_then(|p| p.get("default-run"))
                    .and_then(Toml::as_str)
                    == Some(label)
                {
                    evidence.push(c.evidence("package.default-run", "default-run", label));
                }
                entries.push(Candidate {
                    title: format!("{package_name} · bin {label}"),
                    detail: "Explicit Cargo binary target".into(),
                    target,
                    evidence,
                });
            }
        }
        Ok(entries)
    }
}
struct Python;
impl LaunchProvider for Python {
    fn filename(&self) -> &'static str {
        "pyproject.toml"
    }
    fn discover(&self, c: Config<'_>, ctx: &Context<'_>) -> Result<Vec<Candidate>, String> {
        let t: Toml = toml::from_str(c.text).map_err(|e| e.to_string())?;
        let Some(project) = t.get("project") else {
            return Ok(vec![]);
        };
        let name = project
            .get("name")
            .and_then(Toml::as_str)
            .unwrap_or("python");
        let mut entries = Vec::new();
        for group in ["scripts", "gui-scripts"] {
            let Some(scripts) = project.get(group).and_then(Toml::as_table) else {
                continue;
            };
            for (key, raw) in scripts {
                let Some(raw) = raw.as_str() else {
                    continue;
                };
                let target = (|| {
                    let (module, function) = raw.split_once(':')?;
                    if module.is_empty()
                        || function.is_empty()
                        || module.split('.').any(|p| {
                            p.is_empty() || !p.chars().all(|c| c.is_alphanumeric() || c == '_')
                        })
                    {
                        return None;
                    }
                    let path = module.replace('.', "/");
                    let dirs = [c.dir().to_owned(), c.dir().join("src")];
                    let id = unique(
                        dirs.into_iter()
                            .flat_map(|d| {
                                [
                                    d.join(&path).with_extension("py"),
                                    d.join(&path).join("__init__.py"),
                                ]
                            })
                            .filter_map(|p| ctx.modules.get(&p).copied()),
                    )?;
                    symbol(ctx, id, function)
                })();
                entries.push(Candidate {
                    title: format!("{name} · {key}"),
                    detail: format!("Python project.{group} entry"),
                    target,
                    evidence: vec![c.evidence(&format!("project.{group}.{key}"), key, raw)],
                });
            }
        }
        Ok(entries)
    }
}

pub(super) fn index(
    root: &Path,
    mut paths: Vec<PathBuf>,
    modules: &BTreeMap<PathBuf, Id>,
    classes: &BTreeMap<String, Vec<Id>>,
    namespaces: &BTreeMap<PathBuf, (String, usize)>,
    graph: &mut Graph,
    groups: &mut BTreeMap<EntryClass, Id>,
) {
    paths.sort();
    let mut configs = BTreeMap::new();
    for abs in paths {
        let Ok(path) = abs.strip_prefix(root) else {
            continue;
        };
        if !fs::metadata(&abs).is_ok_and(|m| m.len() <= 1_000_000) {
            continue;
        }
        if let Ok(text) = fs::read_to_string(abs.clone()) {
            graph
                .source_revisions
                .insert(path.to_string_lossy().into_owned(), source_revision(&text));
            configs.insert(path.to_owned(), text);
        }
    }
    let providers: &[&dyn LaunchProvider] = &[&Package, &Cargo, &Python, &android::Android];
    let mut candidates = Vec::new();
    // Borrow the immutable source graph while discovering, only then add nodes.
    {
        let ctx = Context {
            configs: &configs,
            modules,
            graph,
            classes,
            namespaces,
        };
        let mut warnings = Vec::new();
        for (path, text) in &configs {
            for provider in providers {
                if path.file_name().is_some_and(|f| f == provider.filename()) {
                    match provider.discover(Config { path, text }, &ctx) {
                        Ok(items) => candidates.extend(items),
                        Err(e) => warnings.push(format!("Manifest {}: {e}", path.display())),
                    }
                }
            }
        }
        graph.warnings.extend(warnings);
    }
    for c in candidates {
        let category = *groups.entry(EntryClass::Launch).or_insert_with(|| {
            let id = graph.add(
                Kind::EntryGroup,
                EntryClass::Launch.label().into(),
                "Configuration-backed and syntax-only entry candidates; not proof of execution."
                    .into(),
                None,
            );
            graph.link(0, id, Relation::Contains);
            id
        });
        // If source cannot be resolved, keep the declaration visible and
        // open its real manifest location instead of inventing a source path.
        let loc = c
            .target
            .and_then(|i| graph.nodes[i].location.clone())
            .or_else(|| {
                c.evidence.first().map(|e| Location {
                    path: e.path.clone(),
                    line: e.line.unwrap_or(1),
                    end_line: e.line.unwrap_or(1),
                })
            });
        let resolution = match c.target {
            Some(_)
                if c.evidence
                    .iter()
                    .any(|e| e.field == "compilerOptions.outDir") =>
            {
                "Source candidate via explicit tsc rootDir/outDir mapping; build not verified"
            }
            Some(_) => "Resolved local source candidate",
            None => "Unresolved source; showing declaration",
        };
        graph.nodes[category].detail =
            "Configuration-backed and syntax-only entry candidates; not proof of execution.".into();
        // Prefer manifest evidence over the redundant syntax-only entry for
        // the exact same symbol; preserve distinct named manifest targets.
        let existing = c.target.and_then(|target| {
            graph.entry_children(category).into_iter().find(|&id| {
                graph.nodes[id].evidence.is_empty()
                    && graph.outgoing(id, Relation::Exposes).contains(&target)
            })
        });
        let detail = format!("{} · {resolution}", c.detail);
        let id = if let Some(id) = existing {
            graph.nodes[id].name = c.title;
            graph.nodes[id].detail = detail;
            graph.nodes[id].location = loc;
            id
        } else {
            graph.add(Kind::Entrypoint, c.title, detail, loc)
        };
        graph.nodes[id].evidence = c.evidence;
        graph.link(category, id, Relation::Contains);
        if let Some(target) = c.target {
            graph.link(id, target, Relation::Exposes);
        }
    }
}
