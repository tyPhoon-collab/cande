//! Source discovery and bounded, read-only source loading.
use super::{Language, manifest, path_label};
use std::{
    fs,
    path::{Path, PathBuf},
};
pub(super) struct Catalog {
    pub paths: Vec<PathBuf>,
    pub manifests: Vec<PathBuf>,
    pub pubspecs: Vec<PathBuf>,
    pub go_mods: Vec<PathBuf>,
}
pub(super) fn discover(root: &Path, warnings: &mut Vec<String>) -> Catalog {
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
    let mut go_mods = Vec::new();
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
            Ok(e) if e.file_type().is_some_and(|f| f.is_file()) && e.file_name() == "go.mod" => {
                go_mods.push(e.into_path())
            }
            Err(e) => warnings.push(e.to_string()),
            _ => {}
        }
    }
    paths.sort();
    Catalog {
        paths,
        manifests,
        pubspecs,
        go_mods,
    }
}
pub(super) fn read_source(abs: &Path, path: &Path, warnings: &mut Vec<String>) -> Option<String> {
    let metadata = match fs::metadata(abs) {
        Ok(m) => m,
        Err(e) => {
            warnings.push(format!("{}: {e}", path_label(path)));
            return None;
        }
    };
    if metadata.len() > 2_000_000 {
        warnings.push(format!("Skipped large source: {}", path_label(path)));
        return None;
    }
    let source = match fs::read_to_string(abs) {
        Ok(s) => s,
        Err(e) => {
            warnings.push(format!("{}: {e}", path_label(path)));
            return None;
        }
    };
    Some(source)
}
