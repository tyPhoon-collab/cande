//! Shared language recognition and grammar registry.
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Language {
    Rust,
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Swift,
    Kotlin,
    Dart,
    Go,
}
impl Language {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::TypeScript | Self::Tsx => "TypeScript",
            Self::JavaScript => "JavaScript",
            Self::Python => "Python",
            Self::Swift => "Swift",
            Self::Kotlin => "Kotlin",
            Self::Dart => "Dart",
            Self::Go => "Go",
        }
    }
    pub(crate) fn is_ecma(self) -> bool {
        matches!(self, Self::JavaScript | Self::TypeScript | Self::Tsx)
    }
    pub(crate) fn from_path(p: &Path) -> Option<Self> {
        match p.extension()?.to_str()? {
            "rs" => Some(Self::Rust),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "py" => Some(Self::Python),
            "swift" => Some(Self::Swift),
            "kt" | "kts" => Some(Self::Kotlin),
            "dart" => Some(Self::Dart),
            "go" => Some(Self::Go),
            _ => None,
        }
    }
    pub(crate) fn grammar(self) -> tree_sitter::Language {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::Swift => tree_sitter_swift::LANGUAGE.into(),
            Self::Kotlin => tree_sitter_kotlin_ng::LANGUAGE.into(),
            Self::Dart => tree_sitter_dart::LANGUAGE.into(),
            Self::Go => tree_sitter_go::LANGUAGE.into(),
        }
    }
    pub(crate) fn supported_names() -> String {
        let mut names = vec![
            Self::Rust,
            Self::TypeScript,
            Self::Tsx,
            Self::JavaScript,
            Self::Python,
            Self::Swift,
            Self::Kotlin,
            Self::Dart,
            Self::Go,
        ]
        .into_iter()
        .map(Self::name)
        .collect::<Vec<_>>();
        names.dedup();
        names.join(" / ")
    }
}
