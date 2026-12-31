use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn write(root: &Path, name: &str, content: &str) {
    let p = root.join(name);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, content).unwrap();
}
fn read_graph(root: &Path) -> Value {
    let result = Command::new(env!("CARGO_BIN_EXE_cande"))
        .arg(root)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}
#[test]
fn deterministic_mixed_repository() {
    let root = Fixture(
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("mixed-{}", std::process::id())),
    );
    fs::create_dir(&root.0).unwrap();
    write(
        &root.0,
        "Cargo.toml",
        "[package]\nname='fixture'\nversion='0.1.0'\n",
    );
    write(
        &root.0,
        "src/main.rs",
        "mod alpha; mod beta; use crate::{alpha::A,beta::B}; fn main() {}",
    );
    write(&root.0, "src/alpha.rs", "pub struct A;");
    write(&root.0, "src/beta.rs", "pub struct B;");
    write(
        &root.0,
        "web/index.ts",
        "import {x} from './lib/x'; export function run(){return x;}",
    );
    write(&root.0, "web/lib/x.ts", "export const x = 1;");
    write(
        &root.0,
        "node_modules/ignored.ts",
        "export function dont_index(){}",
    );
    write(&root.0, ".gitignore", "ignored.ts\n");
    write(&root.0, "ignored.ts", "export const ignored=true;");
    let g = read_graph(&root.0);
    assert_eq!(g, read_graph(&root.0), "graph should be deterministic");
    let revisions = g["source_revisions"].as_object().unwrap();
    for path in [
        "Cargo.toml",
        "src/main.rs",
        "src/alpha.rs",
        "src/beta.rs",
        "web/index.ts",
        "web/lib/x.ts",
    ] {
        assert!(revisions.contains_key(path), "missing revision for {path}");
    }
    assert!(revisions.keys().all(|path| !path.contains('\\')));
    for node in g["nodes"].as_array().unwrap() {
        if let Some(path) = node["location"]["path"].as_str() {
            assert!(revisions.contains_key(path), "untracked location: {path}");
        }
    }
    let nodes = g["nodes"].as_array().unwrap();
    let edges = g["edges"].as_array().unwrap();
    let id = |path: &str| {
        nodes
            .iter()
            .find(|n| n["kind"] == "Module" && n["location"]["path"] == path)
            .unwrap()["id"]
            .as_u64()
            .unwrap()
    };
    let import = |from, to| {
        edges
            .iter()
            .any(|e| e["relation"] == "Imports" && e["from"] == from && e["to"] == to)
    };
    assert!(import(id("src/main.rs"), id("src/alpha.rs")));
    assert!(import(id("src/main.rs"), id("src/beta.rs")));
    assert!(import(id("web/index.ts"), id("web/lib/x.ts")));
    assert!(
        nodes
            .iter()
            .any(|n| n["kind"] == "Entrypoint" && n["name"].as_str().unwrap().starts_with("run"))
    );
    for (name, path) in [
        ("1 Launch", "src/main.rs"),
        ("2 Callables", "web/index.ts"),
        ("3 Types", "src/alpha.rs"),
        ("4 Values", "web/lib/x.ts"),
    ] {
        let group = nodes
            .iter()
            .find(|n| n["kind"] == "EntryGroup" && n["name"] == name)
            .unwrap();
        let entry = nodes
            .iter()
            .find(|n| n["kind"] == "Entrypoint" && n["location"]["path"] == path)
            .unwrap();
        let contains = |from: &Value, to: &Value| {
            edges
                .iter()
                .any(|e| e["relation"] == "Contains" && &e["from"] == from && &e["to"] == to)
        };
        assert!(
            contains(&group["id"], &entry["id"])
                || nodes.iter().any(|n| n["kind"] == "EntryGroup"
                    && contains(&group["id"], &n["id"])
                    && contains(&n["id"], &entry["id"]))
        );
    }
    assert!(nodes.iter().all(|n| {
        !n["location"]["path"]
            .as_str()
            .unwrap_or("")
            .contains("ignored")
    }));
}

#[test]
fn javascript_python_and_typescript_project() {
    let root = Fixture(
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("polyglot-{}", std::process::id())),
    );
    fs::create_dir(&root.0).unwrap();
    write(
        &root.0,
        "web/App.jsx",
        r#"import {format} from './format.js'; import {x} from './data'; export const App = () => <div>{format(x)}</div>;"#,
    );
    write(
        &root.0,
        "web/format.js",
        r#"function format(x){return x;} export {format};"#,
    );
    write(&root.0, "web/data.ts", "export const x = 1;");
    write(
        &root.0,
        "web/loader.cjs",
        r#"const fmt=require('./format.js'); exports.load=()=>fmt;"#,
    );
    write(
        &root.0,
        "web/dynamic.mjs",
        r#"export default () => import('./format.js');"#,
    );
    write(&root.0, "src/pkg/__init__.py", "");
    write(&root.0, "dupe.py", "X=1");
    write(&root.0, "src/dupe.py", "X=2");
    write(
        &root.0,
        "src/pkg/helper.py",
        "def helper():\n    return 1\n",
    );
    write(&root.0, "src/pkg/other.py", "class Thing: pass\n");
    write(
        &root.0,
        "src/pkg/main.py",
        r#"from . import helper as h
import pkg.other
import totally_external
import dupe
class Runner: pass
def run(): return h.helper()
def _hidden(): pass
if __name__ == "__main__":
    run()
"#,
    );
    write(
        &root.0,
        "src/pkg/__main__.py",
        "from .main import run\nrun()\n",
    );
    write(
        &root.0,
        ".venv/lib/site-packages/ignored.py",
        "def nope(): pass",
    );
    write(&root.0, "venv/ignored.py", "def nope(): pass");
    write(
        &root.0,
        "web/node_modules/ignored.js",
        "export const nope = 1;",
    );
    let g = read_graph(&root.0);
    assert_eq!(g, read_graph(&root.0));
    assert!(
        g["warnings"].as_array().unwrap().is_empty(),
        "{:?}",
        g["warnings"]
    );
    let nodes = g["nodes"].as_array().unwrap();
    let edges = g["edges"].as_array().unwrap();
    let id = |p: &str| {
        nodes
            .iter()
            .find(|n| n["kind"] == "Module" && n["location"]["path"] == p)
            .unwrap()["id"]
            .as_u64()
            .unwrap()
    };
    for (a, b) in [
        ("web/App.jsx", "web/format.js"),
        ("web/App.jsx", "web/data.ts"),
        ("web/loader.cjs", "web/format.js"),
        ("web/dynamic.mjs", "web/format.js"),
        ("src/pkg/main.py", "src/pkg/helper.py"),
        ("src/pkg/main.py", "src/pkg/other.py"),
        ("src/pkg/__main__.py", "src/pkg/main.py"),
    ] {
        assert!(
            edges
                .iter()
                .any(|e| e["relation"] == "Imports" && e["from"] == id(a) && e["to"] == id(b)),
            "missing {a} -> {b}"
        );
    }
    assert!(!edges.iter().any(|e| e["relation"] == "Imports"
        && e["from"] == id("src/pkg/main.py")
        && (e["to"] == id("dupe.py") || e["to"] == id("src/dupe.py"))));
    for (name, path, category) in [
        ("App", "web/App.jsx", "2 Callables"),
        ("format", "web/format.js", "2 Callables"),
        ("load", "web/loader.cjs", "2 Callables"),
        ("default", "web/dynamic.mjs", "2 Callables"),
        ("Runner", "src/pkg/main.py", "3 Types"),
        ("run", "src/pkg/main.py", "2 Callables"),
        ("__main__ guard", "src/pkg/main.py", "1 Launch"),
        ("__main__ module", "src/pkg/__main__.py", "1 Launch"),
    ] {
        let entry = nodes
            .iter()
            .find(|n| {
                n["kind"] == "Entrypoint"
                    && n["name"].as_str().unwrap().starts_with(name)
                    && n["location"]["path"] == path
            })
            .unwrap_or_else(|| panic!("missing {name} {path}"));
        let parent = |n: &Value| {
            edges
                .iter()
                .find(|e| e["relation"] == "Contains" && e["to"] == n["id"])
                .and_then(|e| nodes.iter().find(|m| m["id"] == e["from"]))
        };
        let p = parent(entry).unwrap();
        assert!(
            p["name"] == category || parent(p).is_some_and(|n| n["name"] == category),
            "wrong class for {name}"
        );
    }
    assert!(
        !nodes.iter().any(
            |n| n["kind"] == "Entrypoint" && n["name"].as_str().unwrap().starts_with("_hidden")
        )
    );
    assert!(nodes.iter().all(|n| {
        !n["location"]["path"]
            .as_str()
            .unwrap_or("")
            .contains("ignored")
    }));
}

#[test]
fn manifest_launch_discovery() {
    let root = Fixture(
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("launch-{}", std::process::id())),
    );
    fs::create_dir(&root.0).unwrap();
    write(
        &root.0,
        "desktop/package.json",
        r#"{
 "name":"desktop",
 "main":"dist/src/app/main.js",
 "scripts":{"start":"electron ."}
}"#,
    );
    write(
        &root.0,
        "desktop/tsconfig.json",
        r#"{
 // explicit compiler layout
 "compilerOptions":{
   "rootDir":".",
   "outDir":"dist",
 },
 "include":["src/**/*.ts"],
}"#,
    );
    write(
        &root.0,
        "desktop/src/app/main.ts",
        "import { boot } from './boot'; boot();",
    );
    write(
        &root.0,
        "desktop/src/app/boot.ts",
        "export function boot(){}",
    );
    write(
        &root.0,
        "node/package.json",
        r#"{"name":"tools","bin":{"hello":"./cli.js"},"scripts":{"start":"node ./index.js","dev":"node ./cli.js && touch ../outside"}} "#,
    );
    write(&root.0, "node/cli.js", "console.log('hello');");
    write(&root.0, "node/index.js", "console.log('start');");
    write(
        &root.0,
        "python/pyproject.toml",
        "[project]\nname='pytool'\n[project.scripts]\nhello='pkg.cli:main'\nmissing='pkg.cli:absent'\n",
    );
    write(&root.0, "python/src/pkg/cli.py", "def main():\n    pass\n");
    write(
        &root.0,
        "rust/Cargo.toml",
        "[package]\nname='rtool'\nversion='0.1.0'\n[[bin]]\nname='extra'\npath='custom/entry.rs'\n[[bin]]\nname='conventional'\npath='src/main.rs'\n",
    );
    write(&root.0, "rust/custom/entry.rs", "fn main() {}");
    write(&root.0, "rust/src/main.rs", "fn main() {}");
    write(
        &root.0,
        "bad/package.json",
        r#"{"name":"bad","main":"../../external.js"}"#,
    );
    write(
        &root.0,
        "noemit/package.json",
        r#"{"name":"noemit","main":"dist/x.js"}"#,
    );
    write(
        &root.0,
        "noemit/tsconfig.json",
        r#"{"compilerOptions":{"rootDir":"src","outDir":"dist","noEmit":true}}"#,
    );
    write(&root.0, "noemit/src/x.ts", "export function boot(){}");
    let g = read_graph(&root.0);
    assert_eq!(g, read_graph(&root.0));
    let nodes = g["nodes"].as_array().unwrap();
    let edges = g["edges"].as_array().unwrap();
    let entry = |name: &str| {
        nodes
            .iter()
            .find(|n| n["kind"] == "Entrypoint" && n["name"] == name)
            .unwrap_or_else(|| panic!("missing {name}"))
    };
    for (name, path) in [
        ("desktop · Electron start", "desktop/src/app/main.ts"),
        ("tools · bin hello", "node/cli.js"),
        ("tools · start", "node/index.js"),
        ("pytool · hello", "python/src/pkg/cli.py"),
        ("rtool · bin extra", "rust/custom/entry.rs"),
        ("rtool · bin conventional", "rust/src/main.rs"),
    ] {
        let n = entry(name);
        assert_eq!(n["location"]["path"], path);
        assert!(!n["evidence"].as_array().unwrap().is_empty());
        assert!(
            edges
                .iter()
                .any(|e| e["relation"] == "Exposes" && e["from"] == n["id"])
        );
    }
    assert_eq!(
        nodes
            .iter()
            .filter(|n| n["kind"] == "Entrypoint" && n["location"]["path"] == "rust/src/main.rs")
            .count(),
        1
    );
    let e = entry("desktop · Electron start");
    let evidence = e["evidence"].as_array().unwrap();
    assert!(
        evidence
            .iter()
            .any(|e| e["path"] == "desktop/package.json" && e["field"] == "main" && e["line"] == 3)
    );
    assert!(evidence.iter().any(|e| e["path"] == "desktop/tsconfig.json"
        && e["field"] == "compilerOptions.outDir"
        && e["line"] == 5));
    for name in [
        "bad · package main",
        "noemit · package main",
        "pytool · missing",
    ] {
        let n = entry(name);
        assert!(n["detail"].as_str().unwrap().contains("Unresolved"));
        assert!(
            !edges
                .iter()
                .any(|e| e["relation"] == "Exposes" && e["from"] == n["id"])
        );
    }
    assert!(!nodes.iter().any(|n| n["name"] == "tools · dev"));
    assert!(!root.0.join("outside").exists());
}

#[test]
fn static_interfaces_from_mixed_project() {
    let root = Fixture(
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("interfaces-{}", std::process::id())),
    );
    fs::create_dir(&root.0).unwrap();
    write(&root.0, "app/package.json", r#"{"name":"app"}"#);
    write(
        &root.0,
        "app/protocol.ts",
        r#"
export const IPC = "app:request" as const;
interface Invokes { ping: { args: [message:string]; result: string }; }
type Invoke<K extends keyof Invokes> = (...args: Invokes[K]["args"])=>Promise<Invokes[K]["result"]>;
export interface API { ping: Invoke<"ping">; }
"#,
    );
    write(
        &root.0,
        "app/shared.ts",
        "export { IPC, type API } from './protocol.js';",
    );
    write(
        &root.0,
        "app/main.ts",
        r#"
import {ipcMain} from 'electron';
import {IPC} from './shared.js';
ipcMain.handle(IPC, (event, op, ...args)=> op);
ipcMain.on(IPC + ':scroll', (event, delta) => {});
"#,
    );
    write(
        &root.0,
        "app/preload.ts",
        r#"
import {ipcRenderer, contextBridge} from 'electron';
import {IPC as BASE, type API} from './protocol.js';
const CHANNEL = BASE;
const api: API = {
 ping: (message:string) => ipcRenderer.invoke(CHANNEL, 'ping', message)
};
contextBridge.exposeInMainWorld('sample', api);
ipcRenderer.send(CHANNEL + ':scroll', 1);
function one() {const event = `${CHANNEL}:one`; ipcRenderer.on(event, cb);}
function two() {const event = `${CHANNEL}:two`; ipcRenderer.on(event, cb);}
ipcRenderer.invoke(dynamicChannel(), 'bad');
function unrelated() { fake.invoke('not-ipc', 2); }
"#,
    );
    write(&root.0, "other/package.json", r#"{"name":"other"}"#);
    write(
        &root.0,
        "other/main.ts",
        r#"import {ipcMain} from 'electron'; ipcMain.handle("app:request",()=>1);"#,
    );
    write(
        &root.0,
        "rust/src/mcp.rs",
        r#"
use rmcp::{tool, tool_router};
use rmcp::handler::server::wrapper::Parameters;
struct PageArgs { id: String, offset: Option<usize> }
struct Server;
#[tool_router]
impl Server {
    #[tool(description="Read page", name="read_page")]
    async fn read(&self, Parameters(args): Parameters<PageArgs>) -> Result<CallToolResult, ToolError> { todo!() }
    #[tool(description="List")]
    fn overview(&self) -> String { String::new() }
}
"#,
    );
    write(&root.0, "not_mcp.rs", r#"#[tool] fn not_tool() {}"#);
    let g = read_graph(&root.0);
    assert_eq!(g, read_graph(&root.0));
    let nodes = g["nodes"].as_array().unwrap();
    let edges = g["edges"].as_array().unwrap();
    let entries: Vec<_> = nodes.iter().filter(|n| n["kind"] == "Interface").collect();
    let matching = |name: &str| {
        entries
            .iter()
            .copied()
            .find(|n| n["name"] == name)
            .unwrap_or_else(|| panic!("missing {name}: {entries:?}"))
    };
    let sites = |n: &Value| {
        edges
            .iter()
            .filter(|e| e["relation"] == "Contains" && e["from"] == n["id"])
            .filter_map(|e| nodes.iter().find(|m| m["id"] == e["to"]))
            .collect::<Vec<_>>()
    };
    let tool = matching("read_page");
    assert_eq!(tool["interface"]["protocol"], "MCP tools");
    assert!(
        tool["interface"]["input"]
            .as_str()
            .unwrap()
            .contains("Parameters<PageArgs>")
    );
    assert!(
        sites(tool)
            .iter()
            .any(|s| s["site_role"] == "contract" && s["location"]["path"] == "rust/src/mcp.rs")
    );
    matching("overview");
    let endpoints: Vec<_> = entries
        .iter()
        .copied()
        .filter(|n| n["name"] == "app:request [invoke]")
        .collect();
    assert_eq!(endpoints.len(), 2);
    assert!(
        endpoints
            .iter()
            .any(|n| sites(n).iter().any(|s| s["site_role"] == "handler")
                && sites(n).iter().any(|s| s["site_role"] == "caller")
                && n["detail"].as_str().unwrap().contains("ping"))
    );
    let scroll = matching("app:request:scroll [to-main]");
    assert_eq!(sites(scroll).len(), 2);
    matching("app:request:one [to-renderer]");
    matching("app:request:two [to-renderer]");
    let bridge = matching("sample.ping");
    assert_eq!(bridge["interface"]["input"], "[message:string]");
    assert_eq!(bridge["interface"]["output"], "string");
    assert!(
        sites(bridge)
            .iter()
            .any(|s| s["site_role"] == "contract" && s["location"]["path"] == "app/protocol.ts")
    );
    assert!(
        entries
            .iter()
            .any(|n| n["name"].as_str().unwrap().contains("[unresolved]"))
    );
    assert!(
        !entries
            .iter()
            .any(|n| n["name"] == "not_tool" || n["name"].as_str().unwrap().contains("not-ipc"))
    );
}

#[test]
fn swift_kotlin_and_existing_languages_coexist() {
    let root = Fixture(
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("native-mixed-{}", std::process::id())),
    );
    fs::create_dir(&root.0).unwrap();
    write(
        &root.0,
        "ios/App.swift",
        r#"import Foundation
@main
struct Application {
    static func main() {}
    private var count = 1
    public func run() {}
}
public class Service {
    public var value: Int = 0
    private func helper() {}
}
protocol Routable {
    func route()
}
public typealias Alias = Service
private func hidden() {}
public func exported() { let local = 2 }
"#,
    );
    write(&root.0, "cli/main.swift", "print(\"hello\")\n");
    write(
        &root.0,
        "android/App.kt",
        r#"package demo.app
import demo.core.Service
import demo.core.unique as alias
import demo.core.Ambiguous
import demo.core.*
fun main() {
    val local = 1
}
class Screen {
    fun run() {}
    private val count = 1
}
interface Routable {
    fun route()
}
object Router {
    fun route() {}
}
typealias Alias = Screen
internal fun hidden() {}
private val secret = 3
val top = 4
fun String.ext() = this
fun String.main() = this
"#,
    );
    write(
        &root.0,
        "android/Service.kt",
        "package demo.core\nclass Service\n",
    );
    write(
        &root.0,
        "android/Unique.kt",
        "package demo.core\nfun unique() {}\n",
    );
    write(
        &root.0,
        "android/Duplicate.kt",
        "package demo.core\nclass Ambiguous\n",
    );
    write(
        &root.0,
        "android/Other.kt",
        "package demo.core\nclass Ambiguous\n",
    );
    write(&root.0, "scripts/build.gradle.kts", "val version = 1\n");
    write(&root.0, "web/index.ts", "export function run() {}\n");
    write(&root.0, "python/tool.py", "def run():\n    pass\n");
    let graph = read_graph(&root.0);
    assert_eq!(graph, read_graph(&root.0));
    let nodes = graph["nodes"].as_array().unwrap();
    let edges = graph["edges"].as_array().unwrap();
    let node = |kind: &str, name: &str, path: &str| {
        nodes
            .iter()
            .any(|n| n["kind"] == kind && n["name"] == name && n["location"]["path"] == path)
    };
    for (name, file) in [
        ("Application", "ios/App.swift"),
        ("Service", "ios/App.swift"),
        ("run", "ios/App.swift"),
        ("count", "ios/App.swift"),
        ("Alias", "ios/App.swift"),
        ("route", "ios/App.swift"),
        ("main", "android/App.kt"),
        ("Screen", "android/App.kt"),
        ("Routable", "android/App.kt"),
        ("Router", "android/App.kt"),
        ("Alias", "android/App.kt"),
        ("top", "android/App.kt"),
        ("version", "scripts/build.gradle.kts"),
        ("run", "web/index.ts"),
        ("run", "python/tool.py"),
    ] {
        assert!(node("Symbol", name, file), "missing {name} in {file}");
    }
    assert!(!node("Symbol", "local", "ios/App.swift"));
    assert!(!node("Symbol", "local", "android/App.kt"));
    let launch = nodes
        .iter()
        .find(|n| n["kind"] == "EntryGroup" && n["name"] == "1 Launch")
        .unwrap()["id"]
        .clone();
    let candidates: Vec<_> = edges
        .iter()
        .filter(|e| e["relation"] == "Contains" && e["from"] == launch)
        .filter_map(|e| nodes.iter().find(|n| n["id"] == e["to"]))
        .map(|n| n["name"].as_str().unwrap())
        .collect();
    assert!(candidates.contains(&"Application · ios/App.swift"));
    assert!(candidates.contains(&"main.swift · cli/main.swift"));
    assert!(candidates.contains(&"main · android/App.kt"));
    assert_eq!(
        candidates
            .iter()
            .filter(|name| **name == "main · android/App.kt")
            .count(),
        1
    );
    assert!(!nodes.iter().any(|n| {
        n["kind"] == "Entrypoint"
            && n["name"]
                .as_str()
                .is_some_and(|s| s.starts_with("hidden ·") || s.starts_with("secret ·"))
    }));
    let module = |path: &str| {
        nodes
            .iter()
            .find(|n| n["kind"] == "Module" && n["location"]["path"] == path)
            .unwrap()
    };
    let app = module("android/App.kt");
    let service = module("android/Service.kt");
    let other = module("android/Other.kt");
    let unique = module("android/Unique.kt");
    let duplicate = module("android/Duplicate.kt");
    let imports: Vec<_> = edges
        .iter()
        .filter(|e| e["relation"] == "Imports" && e["from"] == app["id"])
        .collect();
    assert!(imports.iter().any(|e| e["to"] == service["id"]));
    assert!(imports.iter().any(|e| e["to"] == unique["id"]));
    assert!(!imports.iter().any(|e| e["to"] == duplicate["id"]));
    assert!(!imports.iter().any(|e| e["to"] == other["id"]));
    assert!(app["detail"].as_str().unwrap().contains("Ambiguous"));
    assert!(app["detail"].as_str().unwrap().contains("demo.core.*"));
    assert!(
        module("ios/App.swift")["detail"]
            .as_str()
            .unwrap()
            .contains("import Foundation")
    );
    assert_eq!(graph["warnings"].as_array().unwrap(), &Vec::<Value>::new());
}

#[test]
fn android_launch_from_manifest_evidence() {
    let root = Fixture(
        Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("android-launch-{}", std::process::id())),
    );
    fs::create_dir(&root.0).unwrap();
    write(
        &root.0,
        "app/build.gradle.kts",
        r#"android {
    namespace = "com.example.app"
    defaultConfig { applicationId = "different.application.id" }
}
"#,
    );
    write(
        &root.0,
        "app/src/main/kotlin/ActualFile.kt",
        "package com.example.app\nclass MainActivity {}\n",
    );
    write(
        &root.0,
        "other/src/main/kotlin/Other.kt",
        "package com.example.app\nclass MainActivity {}\n",
    );
    write(
        &root.0,
        "app/src/main/kotlin/Types.kt",
        "package com.example.app\nclass Ambiguous {}\n",
    );
    write(
        &root.0,
        "app/src/main/kotlin/Duplicate.kt",
        "package com.example.app\nclass Ambiguous {}\n",
    );
    write(
        &root.0,
        "app/src/main/kotlin/NotClass.kt",
        "package com.example.app\ninterface NotClass {}\n",
    );
    write(
        &root.0,
        "app/src/main/AndroidManifest.xml",
        r#"<manifest xmlns:a="http://schemas.android.com/apk/res/android">
  <application>
    <!-- <activity a:name=".Commented"><intent-filter><action a:name="android.intent.action.MAIN"/><category a:name="android.intent.category.LAUNCHER"/></intent-filter></activity> -->
    <activity a:name=".MainActivity">
      <intent-filter>
        <action a:name="android.intent.action.MAIN" />
        <category a:name="android.intent.category.LAUNCHER" />
      </intent-filter>
    </activity>
    <activity-alias a:name=".Alias" a:targetActivity=".MainActivity">
      <intent-filter><action a:name="android.intent.action.MAIN"/><category a:name="android.intent.category.LAUNCHER"/></intent-filter>
    </activity-alias>
    <activity a:name=".Split">
      <intent-filter><action a:name="android.intent.action.MAIN"/></intent-filter>
      <intent-filter><category a:name="android.intent.category.LAUNCHER"/></intent-filter>
    </activity>
    <activity a:name=".Ambiguous">
      <intent-filter><action a:name="android.intent.action.MAIN"/><category a:name="android.intent.category.LAUNCHER"/></intent-filter>
    </activity>
    <activity a:name=".Missing">
      <intent-filter><action a:name="android.intent.action.MAIN"/><category a:name="android.intent.category.LAUNCHER"/></intent-filter>
    </activity>
    <activity a:name=".NotClass">
      <intent-filter><action a:name="android.intent.action.MAIN"/><category a:name="android.intent.category.LAUNCHER"/></intent-filter>
    </activity>
    <activity name=".Unqualified">
      <intent-filter><action a:name="android.intent.action.MAIN"/><category a:name="android.intent.category.LAUNCHER"/></intent-filter>
    </activity>
  </application>
</manifest>"#,
    );
    write(
        &root.0,
        "legacy/src/main/Screen.kt",
        "package old.pkg\nclass Screen {}\n",
    );
    write(
        &root.0,
        "legacy/src/main/AndroidManifest.xml",
        r#"<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="old.pkg">
      <application><activity android:name=".Screen"><intent-filter><action android:name="android.intent.action.MAIN"/><category android:name="android.intent.category.LAUNCHER"/></intent-filter></activity></application>
    </manifest>"#,
    );
    write(
        &root.0,
        "dynamic/build.gradle.kts",
        "android { namespace = project.property(\"namespace\").toString() }",
    );
    write(
        &root.0,
        "dynamic/src/main/Dyn.kt",
        "package x.y\nclass Dyn {}\n",
    );
    write(
        &root.0,
        "dynamic/src/main/AndroidManifest.xml",
        r#"<manifest xmlns:android="http://schemas.android.com/apk/res/android">
      <application><activity android:name=".Dyn"><intent-filter><action android:name="android.intent.action.MAIN"/><category android:name="android.intent.category.LAUNCHER"/></intent-filter></activity></application>
    </manifest>"#,
    );
    write(
        &root.0,
        "broken/AndroidManifest.xml",
        "<manifest><application>",
    );
    let g = read_graph(&root.0);
    assert_eq!(g, read_graph(&root.0));
    let nodes = g["nodes"].as_array().unwrap();
    let edges = g["edges"].as_array().unwrap();
    let entry = |name: &str| {
        nodes.iter().find(|n| {
            n["kind"] == "Entrypoint"
                && n["name"]
                    .as_str()
                    .unwrap()
                    .starts_with(&format!("Android · {name} · "))
        })
    };
    let targets = |name: &str| {
        let id = &entry(name).unwrap()["id"];
        edges
            .iter()
            .filter(|e| e["relation"] == "Exposes" && &e["from"] == id)
            .map(|e| &nodes[e["to"].as_u64().unwrap() as usize])
            .collect::<Vec<_>>()
    };
    for name in [".MainActivity", ".Alias"] {
        let v = targets(name);
        assert_eq!(v.len(), 1, "{name}: {:?}", entry(name));
        assert_eq!(
            v[0]["location"]["path"],
            "app/src/main/kotlin/ActualFile.kt"
        );
        assert!(
            entry(name).unwrap()["evidence"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["field"] == "android.namespace"
                    && e["path"] == "app/build.gradle.kts"
                    && e["line"] == 2
                    && e["value"] == "com.example.app")
        );
    }
    let evidence = entry(".MainActivity").unwrap()["evidence"]
        .as_array()
        .unwrap();
    assert!(
        evidence
            .iter()
            .any(|e| e["field"] == "intent-filter.action" && e["line"] == 6)
    );
    assert!(
        evidence
            .iter()
            .any(|e| e["field"] == "intent-filter.category" && e["line"] == 7)
    );
    assert_eq!(
        targets(".Screen")[0]["location"]["path"],
        "legacy/src/main/Screen.kt"
    );
    for name in [".Ambiguous", ".Missing", ".NotClass", ".Dyn"] {
        assert!(targets(name).is_empty(), "{name}");
        assert!(
            entry(name).unwrap()["location"]["path"]
                .as_str()
                .unwrap()
                .ends_with("AndroidManifest.xml")
        );
    }
    for name in [".Commented", ".Split", ".Unqualified"] {
        assert!(entry(name).is_none());
    }
    assert!(g["warnings"].as_array().unwrap().iter().any(|w| {
        w.as_str()
            .unwrap()
            .contains("Manifest broken/AndroidManifest.xml")
    }));
}

#[test]
fn dart_flutter_structure_and_launch() {
    let root = Fixture(
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("dart-{}", std::process::id())),
    );
    fs::create_dir(&root.0).unwrap();
    write(
        &root.0,
        "app/pubspec.yaml",
        "# explicit top-level package\nname: sample_app\ndependencies:\n  flutter:\n    sdk: flutter\n",
    );
    write(
        &root.0,
        "app/lib/main.dart",
        r#"import 'package:flutter/material.dart';
import 'package:sample_app/widget.dart' as local;
import 'helpers.dart';
import 'package:unresolved/unknown.dart';
export 'helpers.dart';
part 'extra.dart';

void main() {
  runApp(Wrapper(child: const _App()));
}

class _App extends StatelessWidget {
  const _App();
  Widget build(BuildContext context) => const local.Screen();
}
"#,
    );
    write(&root.0, "app/lib/widget.dart", "class Screen {}\n");
    write(&root.0, "app/lib/helpers.dart", "int helper() => 1;\n");
    write(
        &root.0,
        "app/lib/extra.dart",
        "part of 'main.dart';\nfinal value = 1;\n",
    );
    write(
        &root.0,
        "app/lib/other.dart",
        r#"import 'package:flutter/widgets.dart' as fw;
import 'package:sample_app/widget.dart' as local;
void main() => fw.runApp(local.Screen());
"#,
    );
    write(
        &root.0,
        "app/lib/shadow.dart",
        r#"import 'package:flutter/material.dart';
void runApp(Object fake) {}
void main() => runApp(Object());
"#,
    );
    write(
        &root.0,
        "app/lib/nonflutter.dart",
        "void main() => runApp(Object());\n",
    );
    write(
        &root.0,
        "app/lib/conditional.dart",
        "import 'helpers.dart' if (dart.library.io) 'widget.dart';\n",
    );
    write(&root.0, "dup1/pubspec.yaml", "name: duplicated\n");
    write(&root.0, "dup2/pubspec.yaml", "name: duplicated\n");
    write(&root.0, "dup1/lib/other.dart", "class A {}\n");
    write(&root.0, "dup2/lib/other.dart", "class A {}\n");
    write(
        &root.0,
        "app/lib/duplicate.dart",
        "import 'package:duplicated/other.dart';\n",
    );
    write(&root.0, "danger/pubspec.yaml", "name: bad\nname: bad\n");
    write(&root.0, "danger/lib/file.dart", "class Bad {}\n");
    write(
        &root.0,
        "app/lib/bad.dart",
        "import 'package:bad/file.dart';\n",
    );
    let graph = read_graph(&root.0);
    assert_eq!(graph, read_graph(&root.0));
    let nodes = graph["nodes"].as_array().unwrap();
    let edges = graph["edges"].as_array().unwrap();
    let module = |path: &str| {
        nodes
            .iter()
            .find(|n| n["kind"] == "Module" && n["location"]["path"] == path)
            .unwrap()
    };
    let imported = |from: &str, to: &str| {
        edges.iter().any(|e| {
            e["relation"] == "Imports"
                && e["from"] == module(from)["id"]
                && e["to"] == module(to)["id"]
        })
    };
    assert!(imported("app/lib/main.dart", "app/lib/widget.dart"));
    assert!(imported("app/lib/main.dart", "app/lib/helpers.dart"));
    assert!(imported("app/lib/main.dart", "app/lib/extra.dart"));
    assert!(!imported(
        "app/lib/conditional.dart",
        "app/lib/helpers.dart"
    ));
    for path in ["dup1/lib/other.dart", "dup2/lib/other.dart"] {
        assert!(!imported("app/lib/duplicate.dart", path));
    }
    assert!(!imported("app/lib/bad.dart", "danger/lib/file.dart"));
    let flutter = |path: &str| {
        nodes.iter().find(|n| {
            n["kind"] == "Entrypoint"
                && n["name"].as_str().unwrap().starts_with("Flutter ·")
                && n["location"]["path"] == path
        })
    };
    for (path, symbol, target_path) in [
        ("app/lib/main.dart", "_App", "app/lib/main.dart"),
        ("app/lib/other.dart", "Screen", "app/lib/widget.dart"),
    ] {
        let entry = flutter(path).unwrap_or_else(|| panic!("missing Flutter entry: {path}"));
        assert!(
            entry["evidence"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["field"] == "runApp argument (syntax)")
        );
        assert!(edges.iter().any(|e| e["from"] == entry["id"]
            && e["relation"] == "Exposes"
            && nodes[e["to"].as_u64().unwrap() as usize]["name"] == symbol
            && nodes[e["to"].as_u64().unwrap() as usize]["location"]["path"] == target_path));
    }
    assert!(flutter("app/lib/shadow.dart").is_none());
    assert!(flutter("app/lib/nonflutter.dart").is_none());
    assert!(nodes.iter().any(|n| n["kind"] == "Symbol"
        && n["name"] == "build"
        && n["location"]["path"] == "app/lib/main.dart"));
}

#[test]
fn go_packages_and_launch() {
    let root =
        Fixture(Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("go-{}", std::process::id())));
    fs::create_dir(&root.0).unwrap();
    write(&root.0, "go.mod", "module example.com/demo\n\ngo 1.24\n");
    write(
        &root.0,
        "cmd/main.go",
        r#"package main
import (
    "fmt"
    x "example.com/demo/lib"
    _ "example.com/demo"
    . `example.com/demo/src`
    "example.com/demo/ambiguous"
    "example.com/demo/nested"
    "example.com/demo/onlytests"
    "example.com/demonstration/lib"
    "example.com/demo/cmd"
)
func main() { fmt.Println(x.Public) }
"#,
    );
    write(&root.0, "root.go", "package root\nfunc Public() {}\n");
    write(&root.0, "src/tool.go", "package tool\nfunc Public() {}\n");
    write(
        &root.0,
        "lib/a.go",
        r#"package lib
type (
    T struct {}
    API interface {
        Get() string
    }
    Alias = T
)
const (
    Public = 1
    hidden = 2
)
var X, Y = 1, 2
func (T) Method() string { return "ok" }
func main() {}
func (T) main() {}
func Hidden() {
    var local = 1
    _ = local
}
"#,
    );
    write(&root.0, "lib/b.go", "package lib\nfunc Other() {}\n");
    write(
        &root.0,
        "lib/b_test.go",
        "package lib_test\nfunc TestOther() {}\n",
    );
    write(&root.0, "ambiguous/a.go", "package first\n");
    write(&root.0, "ambiguous/b.go", "package second\n");
    write(&root.0, "nested/go.mod", "module example.com/demo/nested\n");
    write(&root.0, "nested/lib.go", "package nested\n");
    write(
        &root.0,
        "onlytests/main_test.go",
        "package main\nfunc main() {}\n",
    );
    write(
        &root.0,
        "badmain/main.go",
        "package main\nfunc main(x int) {}\n",
    );
    write(&root.0, "web/index.ts", "export const item = 1;\n");
    let graph = read_graph(&root.0);
    assert_eq!(graph, read_graph(&root.0));
    let nodes = graph["nodes"].as_array().unwrap();
    let edges = graph["edges"].as_array().unwrap();
    let module = |path: &str| {
        nodes
            .iter()
            .find(|n| n["kind"] == "Module" && n["location"]["path"] == path)
            .unwrap()
    };
    let parents = |path: &str| {
        let id = &module(path)["id"];
        edges
            .iter()
            .find(|e| e["relation"] == "Contains" && &e["to"] == id)
            .unwrap()["from"]
            .clone()
    };
    let from = &module("cmd/main.go")["id"];
    let imports: Vec<_> = edges
        .iter()
        .filter(|e| e["relation"] == "Imports" && &e["from"] == from)
        .map(|e| e["to"].clone())
        .collect();
    assert_eq!(imports.len(), 3, "{imports:?}");
    for target in ["lib/a.go", "lib/b.go", "root.go", "src/tool.go"] {
        assert!(imports.contains(&parents(target)), "missing {target}");
    }
    let launch = nodes
        .iter()
        .find(|n| n["kind"] == "EntryGroup" && n["name"] == "1 Launch")
        .unwrap();
    let launched: Vec<_> = edges
        .iter()
        .filter(|e| e["relation"] == "Contains" && e["from"] == launch["id"])
        .collect();
    assert_eq!(launched.len(), 1);
    assert_eq!(
        nodes[launched[0]["to"].as_u64().unwrap() as usize]["location"]["path"],
        "cmd/main.go"
    );
    for name in [
        "T", "API", "Alias", "Public", "X", "Y", "Method", "Other", "Hidden",
    ] {
        assert!(
            nodes
                .iter()
                .any(|n| n["kind"] == "Symbol" && n["name"] == name),
            "{name}"
        );
    }
    assert!(
        !nodes
            .iter()
            .any(|n| n["kind"] == "Symbol" && n["name"] == "local")
    );
    assert!(!nodes.iter().any(
        |n| n["kind"] == "Entrypoint" && n["name"].as_str().unwrap().starts_with("TestOther ·")
    ));
    assert!(
        nodes
            .iter()
            .any(|n| n["kind"] == "File" && n["detail"] == "TypeScript")
    );
    assert!(
        graph["warnings"].as_array().unwrap().is_empty(),
        "{:?}",
        graph["warnings"]
    );
}
