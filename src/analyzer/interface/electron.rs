//! Electron IPC and contextBridge facts, static resolution and protocol records.
use super::{Graph, Id, Node, Record, Site, SiteRole, children, literal, value, walk};
use crate::analyzer::{Import, path_label, resolve};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug)]
enum Expr {
    Text(String),
    Ref(String),
    Join(Vec<Expr>),
    Choice(Vec<Expr>),
    Unknown,
}
#[derive(Clone, Debug)]
struct Binding {
    name: String,
    expr: Expr,
    scope: (usize, usize),
    at: usize,
    exported: bool,
    object: Vec<Site>,
    type_name: Option<String>,
}
#[derive(Clone, Debug)]
struct ImportBinding {
    local: String,
    remote: String,
    source: String,
}
#[derive(Clone, Debug)]
struct Call {
    kind: &'static str,
    role: SiteRole,
    channel: Expr,
    argument: Option<Expr>,
    mux: bool,
    at: usize,
    site: Site,
}
#[derive(Clone, Debug)]
struct Bridge {
    channel: Expr,
    object: Option<String>,
    members: Vec<Site>,
    at: usize,
    site: Site,
}
#[derive(Default, Debug)]
pub(super) struct Facts {
    bindings: Vec<Binding>,
    imports: Vec<ImportBinding>,
    reexports: Vec<ImportBinding>,
    calls: Vec<Call>,
    bridges: Vec<Bridge>,
    types: BTreeMap<String, Vec<Site>>,
    aliases: BTreeMap<String, (String, Site)>,
}
fn expression(n: Node<'_>, src: &str, depth: usize) -> Expr {
    if depth > 12 {
        return Expr::Unknown;
    }
    let rec = |n| expression(n, src, depth + 1);
    match n.kind() {
        "string" => literal(value(n, src))
            .map(Expr::Text)
            .unwrap_or(Expr::Unknown),
        "identifier" => Expr::Ref(value(n, src).into()),
        "as_expression" | "satisfies_expression" | "parenthesized_expression" => {
            n.named_child(0).map(rec).unwrap_or(Expr::Unknown)
        }
        "binary_expression"
            if n.child_by_field_name("operator")
                .is_some_and(|o| value(o, src) == "+") =>
        {
            match (
                n.child_by_field_name("left"),
                n.child_by_field_name("right"),
            ) {
                (Some(a), Some(b)) => Expr::Join(vec![rec(a), rec(b)]),
                _ => Expr::Unknown,
            }
        }
        "template_string" => {
            let mut parts = Vec::new();
            for child in children(n) {
                match child.kind() {
                    "string_fragment" => {
                        let s = value(child, src);
                        if s.contains('\\') {
                            return Expr::Unknown;
                        }
                        parts.push(Expr::Text(s.into()));
                    }
                    "template_substitution" => {
                        parts.push(child.named_child(0).map(rec).unwrap_or(Expr::Unknown))
                    }
                    _ => return Expr::Unknown,
                }
            }
            Expr::Join(parts)
        }
        "ternary_expression" => match (
            n.child_by_field_name("consequence"),
            n.child_by_field_name("alternative"),
        ) {
            (Some(a), Some(b)) => Expr::Choice(vec![rec(a), rec(b)]),
            _ => Expr::Unknown,
        },
        _ => Expr::Unknown,
    }
}
fn location_scope(mut n: Node<'_>) -> (usize, usize) {
    while let Some(p) = n.parent() {
        if matches!(p.kind(), "statement_block" | "program") {
            return (p.start_byte(), p.end_byte());
        }
        n = p;
    }
    (0, n.end_byte())
}
fn is_top(n: Node<'_>) -> bool {
    n.parent().is_some_and(|p| {
        p.kind() == "program"
            || (p.kind() == "export_statement" && p.parent().is_some_and(|q| q.kind() == "program"))
    })
}
fn key(n: Node<'_>, src: &str) -> Option<String> {
    match n.kind() {
        "property_identifier"
        | "identifier"
        | "type_identifier"
        | "shorthand_property_identifier" => Some(value(n, src).into()),
        "string" => literal(value(n, src)),
        _ => None,
    }
}
fn object_members(n: Node<'_>, src: &str, path: &Path) -> Vec<Site> {
    if n.kind() != "object" {
        return vec![];
    }
    children(n)
        .into_iter()
        .filter_map(|p| {
            let k = p
                .child_by_field_name("key")
                .or_else(|| p.child_by_field_name("name"))
                .or_else(|| (p.kind() == "shorthand_property_identifier").then_some(p))?;
            let name = key(k, src)?;
            Some(Site::new(
                SiteRole::Binding,
                name,
                p,
                path,
                "Bridge object member",
            ))
        })
        .collect()
}
fn import_bindings(n: Node<'_>, src: &str, f: &mut Facts) {
    let Some(from) = n
        .child_by_field_name("source")
        .and_then(|x| literal(value(x, src)))
    else {
        return;
    };
    for item in walk(n)
        .into_iter()
        .filter(|n| n.kind() == "import_specifier")
    {
        let Some(remote) = item
            .child_by_field_name("name")
            .map(|x| value(x, src).to_owned())
        else {
            continue;
        };
        let local = item
            .child_by_field_name("alias")
            .map(|x| value(x, src).to_owned())
            .unwrap_or_else(|| remote.clone());
        f.imports.push(ImportBinding {
            local,
            remote,
            source: from.clone(),
        });
    }
}
fn contract_member(n: Node<'_>, src: &str, path: &Path) -> Option<Site> {
    let name = key(n.child_by_field_name("name")?, src)?;
    let mut site = Site::new(SiteRole::Contract, name, n, path, value(n, src));
    let ty = n.child_by_field_name("type").and_then(|x| x.named_child(0));
    let signature = ty.filter(|n| n.kind() == "function_type").unwrap_or(n);
    site.input = signature
        .child_by_field_name("parameters")
        .map(|x| value(x, src).to_owned());
    site.output = signature
        .child_by_field_name("return_type")
        .map(|x| value(x, src).trim_start_matches(':').trim().to_owned());
    if let Some(ty) = ty {
        match ty.kind() {
            "generic_type" => {
                let alias = ty
                    .child_by_field_name("name")
                    .map(|x| value(x, src).to_owned());
                let args = ty
                    .child_by_field_name("type_arguments")
                    .map(children)
                    .unwrap_or_default();
                if let [a] = args.as_slice()
                    && a.kind() == "literal_type"
                    && let Some(k) = a.named_child(0).and_then(|x| literal(value(x, src)))
                    && let Some(alias) = alias
                {
                    site.generic = Some((alias, k));
                }
            }
            "object_type" => {
                for field in children(ty) {
                    let Some(k) = field.child_by_field_name("name").and_then(|x| key(x, src))
                    else {
                        continue;
                    };
                    let v = field
                        .child_by_field_name("type")
                        .map(|x| value(x, src).trim_start_matches(':').trim().to_owned());
                    match k.as_str() {
                        "args" => site.input = v,
                        "result" => site.output = v,
                        _ => {}
                    }
                }
            }
            "tuple_type" => site.input = Some(value(ty, src).into()),
            _ => {}
        }
    }
    Some(site)
}
pub(super) fn collect(root: Node<'_>, src: &str, path: &Path) -> Facts {
    let mut f = Facts::default();
    let nodes = walk(root);
    for &n in &nodes {
        match n.kind() {
            "import_statement" => import_bindings(n, src, &mut f),
            "export_statement" => {
                if let Some(from) = n
                    .child_by_field_name("source")
                    .and_then(|x| literal(value(x, src)))
                {
                    for spec in walk(n)
                        .into_iter()
                        .filter(|n| n.kind() == "export_specifier")
                    {
                        if let Some(remote) = spec
                            .child_by_field_name("name")
                            .map(|x| value(x, src).to_owned())
                        {
                            let local = spec
                                .child_by_field_name("alias")
                                .map(|x| value(x, src).to_owned())
                                .unwrap_or_else(|| remote.clone());
                            f.reexports.push(ImportBinding {
                                local,
                                remote,
                                source: from.clone(),
                            });
                        }
                    }
                }
            }
            "variable_declarator" => {
                let Some(parent) = n.parent().filter(|p| {
                    p.kind() == "lexical_declaration"
                        && value(*p, src).trim_start().starts_with("const ")
                }) else {
                    continue;
                };
                let Some(name) = n
                    .child_by_field_name("name")
                    .filter(|x| x.kind() == "identifier")
                    .map(|x| value(x, src).to_owned())
                else {
                    continue;
                };
                let Some(v) = n.child_by_field_name("value") else {
                    continue;
                };
                let exported = parent.parent().is_some_and(|x| {
                    x.kind() == "export_statement"
                        && x.parent().is_some_and(|q| q.kind() == "program")
                });
                let type_name = n
                    .child_by_field_name("type")
                    .map(|x| value(x, src).trim_start_matches(':').trim().to_owned())
                    .filter(|s| {
                        s.chars()
                            .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
                    });
                f.bindings.push(Binding {
                    name,
                    expr: expression(v, src, 0),
                    scope: location_scope(n),
                    at: n.start_byte(),
                    exported,
                    object: object_members(v, src, path),
                    type_name,
                });
            }
            "interface_declaration" if is_top(n) => {
                if let (Some(name), Some(body)) =
                    (n.child_by_field_name("name"), n.child_by_field_name("body"))
                {
                    let members = children(body)
                        .into_iter()
                        .filter_map(|m| contract_member(m, src, path))
                        .collect();
                    f.types.entry(value(name, src).into()).or_insert(members);
                }
            }
            "type_alias_declaration" if is_top(n) => {
                // Recognize only direct keyof-map function aliases whose
                // type body actually uses Map[K]. No general type expansion.
                if let (Some(name), Some(params), Some(body)) = (
                    n.child_by_field_name("name"),
                    n.child_by_field_name("type_parameters"),
                    n.child_by_field_name("value"),
                ) && body.kind() == "function_type"
                {
                    let ps = children(params);
                    if let [param] = ps.as_slice()
                        && let Some(key) = param.child_by_field_name("name")
                        && let Some(query) = param
                            .child_by_field_name("constraint")
                            .and_then(|x| x.named_child(0))
                            .filter(|x| x.kind() == "index_type_query")
                        && let Some(map) = query
                            .named_child(0)
                            .filter(|x| x.kind() == "type_identifier")
                    {
                        let map = value(map, src);
                        let body: String = value(body, src)
                            .chars()
                            .filter(|c| !c.is_whitespace())
                            .collect();
                        if body.contains(&format!("{map}[{}]", value(key, src))) {
                            f.aliases.entry(value(name, src).into()).or_insert((
                                map.into(),
                                Site::new(
                                    SiteRole::Contract,
                                    value(name, src),
                                    n,
                                    path,
                                    "Keyed function type alias",
                                ),
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let electron = |name: &str| {
        f.imports
            .iter()
            .find(|i| i.local == name && i.source == "electron")
            .map(|i| i.remote.as_str())
    };
    for n in nodes.into_iter().filter(|n| n.kind() == "call_expression") {
        let Some(func) = n
            .child_by_field_name("function")
            .filter(|n| n.kind() == "member_expression")
        else {
            continue;
        };
        let (Some(obj), Some(prop), Some(args)) = (
            func.child_by_field_name("object"),
            func.child_by_field_name("property"),
            n.child_by_field_name("arguments"),
        ) else {
            continue;
        };
        let receiver = value(obj, src);
        let method = value(prop, src);
        let args: Vec<_> = children(args)
            .into_iter()
            .filter(|n| n.kind() != "comment")
            .collect();
        let Some(&channel) = args.first() else {
            continue;
        };
        let imported = electron(receiver);
        if imported == Some("contextBridge") && method == "exposeInMainWorld" {
            if let Some(&obj) = args.get(1) {
                f.bridges.push(Bridge {
                    channel: expression(channel, src, 0),
                    object: (obj.kind() == "identifier").then(|| value(obj, src).to_owned()),
                    members: object_members(obj, src, path),
                    at: n.start_byte(),
                    site: Site::new(
                        SiteRole::Expose,
                        "contextBridge",
                        n,
                        path,
                        "Renderer-visible bridge declaration",
                    ),
                });
            }
            continue;
        }
        let (kind, role) = match (imported, method) {
            (Some("ipcMain"), "handle" | "handleOnce") => ("invoke", SiteRole::Handler),
            (Some("ipcRenderer"), "invoke") => ("invoke", SiteRole::Caller),
            (Some("ipcMain"), "on" | "once") => ("to-main", SiteRole::Handler),
            (Some("ipcRenderer"), "send" | "sendSync") => ("to-main", SiteRole::Sender),
            (Some("ipcRenderer"), "on" | "once") => ("to-renderer", SiteRole::Listener),
            (_, "send")
                if obj.kind() == "member_expression"
                    && obj
                        .child_by_field_name("property")
                        .is_some_and(|p| value(p, src) == "webContents")
                    && f.imports.iter().any(|i| i.source == "electron") =>
            {
                ("to-renderer", SiteRole::SenderCandidate)
            }
            _ => continue,
        };
        let mux = role == SiteRole::Handler
            && kind == "invoke"
            && args
                .get(1)
                .and_then(|n| n.child_by_field_name("parameters"))
                .is_some_and(|p| {
                    children(p).get(1).is_some_and(|n| {
                        let v = value(*n, src);
                        v == "op"
                            || v.starts_with("op:")
                            || v == "operation"
                            || v.starts_with("operation:")
                    })
                });
        let detail = format!("{receiver}.{method} · {}", value(channel, src));
        f.calls.push(Call {
            kind,
            role,
            channel: expression(channel, src, 0),
            argument: args.get(1).map(|n| expression(*n, src, 0)),
            mux,
            at: n.start_byte(),
            site: Site::new(role, format!("{receiver}.{method}"), n, path, detail),
        });
    }
    f
}
struct Context<'a> {
    root: &'a Path,
    files: &'a BTreeMap<PathBuf, super::Facts>,
    modules: &'a BTreeMap<PathBuf, Id>,
    graph: &'a Graph,
}
impl Context<'_> {
    fn resolve_file(&self, path: &Path, source: &str) -> Option<PathBuf> {
        if !source.starts_with('.') {
            return None;
        }
        let id = resolve(
            self.root,
            path,
            &Import::Relative(source.into()),
            self.modules,
            self.graph,
        )?;
        Some(PathBuf::from(
            &self.graph.nodes()[id].location.as_ref()?.path,
        ))
    }
    fn local<'a>(&self, f: &'a Facts, name: &str, at: usize) -> Option<&'a Binding> {
        let mut matches = f
            .bindings
            .iter()
            .filter(|b| b.name == name && b.at < at && b.scope.0 <= at && at <= b.scope.1)
            .collect::<Vec<_>>();
        matches.sort_by_key(|b| (b.scope.1 - b.scope.0, std::cmp::Reverse(b.at)));
        matches.first().copied()
    }
    fn strings(
        &self,
        path: &Path,
        at: usize,
        expr: &Expr,
        depth: usize,
    ) -> Option<BTreeSet<String>> {
        if depth > 14 {
            return None;
        }
        let f = &self.files.get(path)?.electron;
        let rec = |expr| self.strings(path, at, expr, depth + 1);
        match expr {
            Expr::Text(s) => Some(BTreeSet::from([s.clone()])),
            Expr::Ref(name) => {
                if let Some(b) = self.local(f, name, at) {
                    return self.strings(path, b.at, &b.expr, depth + 1);
                }
                let mut imports = f.imports.iter().filter(|i| i.local == *name);
                let i = imports.next()?;
                if imports.next().is_some() {
                    return None;
                }
                let dest = self.resolve_file(path, &i.source)?;
                self.exported_strings(&dest, &i.remote, depth + 1)
            }
            Expr::Join(parts) => {
                let mut acc = BTreeSet::from([String::new()]);
                for part in parts {
                    let values = rec(part)?;
                    if acc.len() * values.len() > 16 {
                        return None;
                    }
                    acc = acc
                        .iter()
                        .flat_map(|a| values.iter().map(move |b| format!("{a}{b}")))
                        .collect();
                }
                Some(acc)
            }
            Expr::Choice(parts) => {
                let mut out = BTreeSet::new();
                for part in parts {
                    out.extend(rec(part)?);
                    if out.len() > 16 {
                        return None;
                    }
                }
                Some(out)
            }
            Expr::Unknown => None,
        }
    }
    fn exported_strings(&self, path: &Path, name: &str, depth: usize) -> Option<BTreeSet<String>> {
        if depth > 14 {
            return None;
        }
        let f = &self.files.get(path)?.electron;
        let mut els = f.bindings.iter().filter(|b| b.name == name && b.exported);
        if let Some(b) = els.next() {
            if els.next().is_some() || f.reexports.iter().any(|i| i.local == name) {
                return None;
            }
            return self.strings(path, b.at, &b.expr, depth + 1);
        }
        let mut exports = f.reexports.iter().filter(|i| i.local == name);
        let i = exports.next()?;
        if exports.next().is_some() {
            return None;
        }
        self.exported_strings(&self.resolve_file(path, &i.source)?, &i.remote, depth + 1)
    }
    fn exported_types(&self, path: &Path, name: &str, depth: usize) -> Option<&Vec<Site>> {
        if depth > 14 {
            return None;
        }
        let f = &self.files.get(path)?.electron;
        if let Some(t) = f.types.get(name) {
            return Some(t);
        }
        let mut exports = f.reexports.iter().filter(|i| i.local == name);
        let i = exports.next()?;
        if exports.next().is_some() {
            return None;
        }
        self.exported_types(&self.resolve_file(path, &i.source)?, &i.remote, depth + 1)
    }
    fn type_members(&self, path: &Path, name: &str) -> Option<&Vec<Site>> {
        let f = &self.files.get(path)?.electron;
        if let Some(t) = f.types.get(name) {
            return Some(t);
        }
        let mut imports = f.imports.iter().filter(|i| i.local == name);
        let i = imports.next()?;
        if imports.next().is_some() {
            return None;
        }
        let dest = self.resolve_file(path, &i.source)?;
        self.exported_types(&dest, &i.remote, 0)
    }
    fn package(&self, path: &Path) -> PathBuf {
        path.ancestors()
            .skip(1)
            .find(|p| self.root.join(p).join("package.json").is_file())
            .unwrap_or(Path::new(""))
            .to_owned()
    }
}
fn is_test_path(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c.as_os_str().to_str(), Some("test" | "tests" | "__tests__")))
        || path
            .file_name()
            .and_then(|x| x.to_str())
            .is_some_and(|n| n.contains(".test.") || n.contains(".spec."))
}
fn ipc_records(ctx: &Context<'_>) -> Vec<Record> {
    let mut out = Vec::new();
    type ChannelKey = (PathBuf, String, String, bool);
    type CallSite<'a> = (&'a Path, &'a Call, bool);
    let mut calls: BTreeMap<ChannelKey, Vec<CallSite<'_>>> = BTreeMap::new();
    for (path, f) in ctx.files {
        let f = &f.electron;
        let package = ctx.package(path);
        for c in &f.calls {
            let values = ctx.strings(path, c.at, &c.channel, 0);
            let resolved = values.as_ref().is_some_and(|s| s.len() == 1);
            let names = values.filter(|s| !s.is_empty()).unwrap_or_else(|| {
                BTreeSet::from([format!(
                    "[unresolved] {}:{}",
                    path_label(path),
                    c.site.location.line
                )])
            });
            for name in names {
                calls
                    .entry((package.clone(), name, c.kind.into(), is_test_path(path)))
                    .or_default()
                    .push((path, c, resolved));
            }
        }
    }
    for ((package, name, kind, test), items) in calls {
        let mux = items.iter().any(|(_, c, _)| c.mux);
        let mut ops = BTreeSet::new();
        let mut sites = Vec::new();
        let mut handlers = 0;
        let mut callers = 0;
        let exact = items.iter().all(|(_, _, r)| *r);
        for (path, c, _) in items {
            let mut site = c.site.clone();
            if c.role == SiteRole::Handler || c.role == SiteRole::Listener {
                handlers += 1;
            } else {
                callers += 1;
            }
            if mux
                && c.role == SiteRole::Caller
                && let Some(values) = c
                    .argument
                    .as_ref()
                    .and_then(|a| ctx.strings(path, c.at, a, 0))
            {
                let ops_label = values.iter().cloned().collect::<Vec<_>>().join(" | ");
                site.name = format!("invoke {ops_label}");
                ops.extend(values);
            }
            sites.push(site);
        }
        sites.sort_by_key(|s| {
            (
                !matches!(s.role, SiteRole::Handler | SiteRole::Listener),
                s.location.path.clone(),
                s.location.line,
            )
        });
        let detail = format!(
            "{} · {} sender/caller, {} handler/listener · package {}{}",
            kind,
            callers,
            handlers,
            path_label(&package),
            if ops.is_empty() {
                String::new()
            } else {
                format!(
                    "\nOperation selectors seen at call sites (dispatch unverified): {}",
                    ops.into_iter().collect::<Vec<_>>().join(", ")
                )
            }
        );
        let title = if test {
            format!("{name} [{kind} · test]")
        } else {
            format!("{name} [{kind}]")
        };
        let confidence = if !exact {
            "Unresolved or multiple channel values; not a unique pairing"
        } else if callers == 0 || handlers == 0 {
            "One side not located"
        } else {
            "Static channel match; runtime registration not verified"
        };
        out.push(Record {
            protocol: "Electron IPC",
            endpoint: name,
            title,
            detail,
            input: None,
            output: None,
            confidence: confidence.into(),
            sites,
        });
    }
    out
}
fn bridge_records(ctx: &Context<'_>) -> Vec<Record> {
    let mut out = Vec::new();
    for (path, f) in ctx.files {
        let f = &f.electron;
        for b in &f.bridges {
            let names = ctx
                .strings(path, b.at, &b.channel, 0)
                .filter(|s| s.len() == 1);
            let Some(name) = names.and_then(|s| s.into_iter().next()) else {
                continue;
            };
            let binding = b.object.as_ref().and_then(|n| ctx.local(f, n, b.at));
            let members = if let Some(binding) = binding {
                &binding.object
            } else {
                &b.members
            };
            let contracts = binding
                .and_then(|x| x.type_name.as_deref())
                .and_then(|t| ctx.type_members(path, t));
            if members.is_empty() {
                out.push(Record {
                    protocol: "Renderer bridge",
                    endpoint: name.clone(),
                    title: name.clone(),
                    detail: "Bridge exposed; object members unresolved".into(),
                    input: None,
                    output: None,
                    confidence: "Static declaration only".into(),
                    sites: vec![b.site.clone()],
                });
            }
            for member in members {
                let mut sites = vec![member.clone(), b.site.clone()];
                let contract = contracts.and_then(|cs| {
                    let mut matches = cs.iter().filter(|c| c.name == member.name);
                    let first = matches.next()?;
                    matches.next().is_none().then_some(first)
                });
                let mut input = contract.and_then(|c| c.input.clone());
                let mut output = contract.and_then(|c| c.output.clone());
                if let Some(contract) = contract {
                    sites.push(contract.clone());
                    if let Some((alias, key)) = &contract.generic {
                        let decl = Path::new(&contract.location.path);
                        if let Some((map, alias_site)) = ctx
                            .files
                            .get(decl)
                            .and_then(|f| f.electron.aliases.get(alias))
                            && let Some(members) = ctx.type_members(decl, map)
                        {
                            let mut props = members.iter().filter(|m| m.name == *key);
                            if let Some(prop) = props.next()
                                && props.next().is_none()
                            {
                                input = prop.input.clone();
                                output = prop.output.clone();
                                sites.push(alias_site.clone());
                                sites.push(prop.clone());
                            }
                        }
                    }
                }
                let title = format!("{name}.{}", member.name);
                out.push(Record {
                    protocol: "Renderer bridge",
                    endpoint: title.clone(),
                    title,
                    detail: contract
                        .map(|c| c.detail.clone())
                        .unwrap_or_else(|| "Exposed object property".into()),
                    input,
                    output,
                    confidence:
                        "Static contextBridge property; declared contract, runtime not verified"
                            .into(),
                    sites,
                });
            }
        }
    }
    out
}

pub(super) fn records(
    root: &Path,
    files: &BTreeMap<PathBuf, super::Facts>,
    modules: &BTreeMap<PathBuf, Id>,
    graph: &Graph,
) -> Vec<Record> {
    let context = Context {
        root,
        files,
        modules,
        graph,
    };
    let mut records = ipc_records(&context);
    records.extend(bridge_records(&context));
    records
}
