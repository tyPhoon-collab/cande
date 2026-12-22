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
