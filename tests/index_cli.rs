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
