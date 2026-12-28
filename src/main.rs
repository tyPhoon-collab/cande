mod analyzer;
mod changes;
mod highlight;
mod language;
mod model;
mod tui;

use std::{env, error::Error, path::PathBuf, time::Instant};

fn main() -> Result<(), Box<dyn Error>> {
    let mut root = None;
    let mut json = false;
    let mut entries = false;
    let mut interfaces = false;
    let mut changes = false;
    let mut local_graph = false;
    for arg in env::args_os().skip(1) {
        if arg == "--json" {
            json = true;
        } else if arg == "--entries" {
            entries = true;
        } else if arg == "--interfaces" {
            interfaces = true;
        } else if arg == "--changes" {
            changes = true;
        } else if arg == "--graph" {
            local_graph = true;
        } else if arg == "--help" || arg == "-h" {
            println!(
                "Usage: cande [PATH] [--json | --entries | --interfaces | --changes | --graph]\nBrowse {} structure without modifying source files.",
                language::Language::supported_names()
            );
            return Ok(());
        } else if arg.to_string_lossy().starts_with('-') {
            return Err(format!("Unknown option: {}", arg.to_string_lossy()).into());
        } else if root.replace(PathBuf::from(arg)).is_some() {
            return Err("Expected at most one project path".into());
        }
    }
    if [json, entries, interfaces, changes, local_graph]
        .into_iter()
        .filter(|x| *x)
        .count()
        > 1
    {
        return Err("Choose one of --json, --entries, --interfaces, --changes, --graph".into());
    }
    let root = root.unwrap_or(env::current_dir()?).canonicalize()?;
    let start = Instant::now();
    let graph = analyzer::index(&root)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&graph)?);
        eprintln!("Indexed in {:?}", start.elapsed());
        return Ok(());
    }
    tui::run(
        root,
        graph,
        start.elapsed(),
        entries,
        interfaces,
        changes,
        local_graph,
    )?;
    Ok(())
}
