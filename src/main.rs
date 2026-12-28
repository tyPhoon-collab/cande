mod analyzer;
mod changes;
mod highlight;
mod language;
mod model;
mod tui;

use std::{env, error::Error, ffi::OsString, path::PathBuf, time::Instant};
use tui::StartupMode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutputMode {
    Json,
    Tui(StartupMode),
}

#[derive(Debug, PartialEq, Eq)]
enum Cli {
    Help,
    Run {
        root: Option<PathBuf>,
        mode: OutputMode,
    },
}

fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Cli, String> {
    let mut root = None;
    let mut mode = None;
    for arg in args {
        let option = match arg.to_str() {
            Some("--json") => OutputMode::Json,
            Some("--entries") => OutputMode::Tui(StartupMode::Entries),
            Some("--interfaces") => OutputMode::Tui(StartupMode::Interfaces),
            Some("--changes") => OutputMode::Tui(StartupMode::Changes),
            Some("--graph") => OutputMode::Tui(StartupMode::Graph),
            Some("--help" | "-h") => return Ok(Cli::Help),
            _ if arg.to_string_lossy().starts_with('-') => {
                return Err(format!("Unknown option: {}", arg.to_string_lossy()));
            }
            _ => {
                if root.replace(PathBuf::from(arg)).is_some() {
                    return Err("Expected at most one project path".into());
                }
                continue;
            }
        };
        if mode.is_some_and(|previous| previous != option) {
            return Err("Choose one of --json, --entries, --interfaces, --changes, --graph".into());
        }
        mode = Some(option);
    }
    Ok(Cli::Run {
        root,
        mode: mode.unwrap_or(OutputMode::Tui(StartupMode::Map)),
    })
}

fn main() -> Result<(), Box<dyn Error>> {
    let Cli::Run { root, mode } = parse(env::args_os().skip(1))? else {
        println!(
            "Usage: cande [PATH] [--json | --entries | --interfaces | --changes | --graph]\nBrowse {} structure without modifying source files.",
            language::Language::supported_names()
        );
        return Ok(());
    };
    let root = root.unwrap_or(env::current_dir()?).canonicalize()?;
    let start = Instant::now();
    let graph = analyzer::index(&root)?;
    match mode {
        OutputMode::Json => {
            println!("{}", serde_json::to_string_pretty(&graph)?);
            eprintln!("Indexed in {:?}", start.elapsed());
        }
        OutputMode::Tui(mode) => tui::run(root, graph, start.elapsed(), mode)?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cli(args: &[&str]) -> Result<Cli, String> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn cli_has_one_explicit_output_mode() {
        assert_eq!(
            cli(&[]).unwrap(),
            Cli::Run {
                root: None,
                mode: OutputMode::Tui(StartupMode::Map)
            }
        );
        assert_eq!(
            cli(&["demo", "--interfaces"]).unwrap(),
            Cli::Run {
                root: Some(PathBuf::from("demo")),
                mode: OutputMode::Tui(StartupMode::Interfaces)
            }
        );
        assert_eq!(
            cli(&["--json", "--json"]).unwrap(),
            Cli::Run {
                root: None,
                mode: OutputMode::Json
            }
        );
        assert!(cli(&["--json", "--graph"]).is_err());
        assert!(cli(&["a", "b"]).is_err());
        assert!(cli(&["--typo"]).is_err());
        assert_eq!(cli(&["-h"]).unwrap(), Cli::Help);
    }
}
