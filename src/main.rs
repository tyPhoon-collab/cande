mod analyzer;
mod model;
mod tui;

use std::{env, error::Error, path::PathBuf, time::Instant};

fn main() -> Result<(), Box<dyn Error>> {
    let mut root = None;
    let mut json = false;
    let mut entries = false;
    for arg in env::args_os().skip(1) {
        if arg == "--json" {
            json = true;
        } else if arg == "--entries" {
            entries = true;
        } else if arg == "--help" || arg == "-h" {
            println!(
                "Usage: cande [PATH] [--json | --entries]\nBrowse Rust / TypeScript / JavaScript / Python structure without modifying source files."
            );
            return Ok(());
        } else if arg.to_string_lossy().starts_with('-') {
            return Err(format!("Unknown option: {}", arg.to_string_lossy()).into());
        } else if root.replace(PathBuf::from(arg)).is_some() {
            return Err("Expected at most one project path".into());
        }
    }
    if json && entries {
        return Err("--json and --entries cannot be combined".into());
    }
    let root = root.unwrap_or(env::current_dir()?).canonicalize()?;
    let start = Instant::now();
    let graph = analyzer::index(&root)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&graph)?);
        eprintln!("Indexed in {:?}", start.elapsed());
        return Ok(());
    }
    tui::run(root, graph, start.elapsed(), entries)?;
    Ok(())
}
