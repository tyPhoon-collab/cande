//! Syntax-aware, cached source preview. Rendering preserves source bytes
//! (except display-only tab/control expansion) and never runs source code.
use crate::analyzer::Language;
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use std::{collections::BTreeMap, path::Path};
use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};

const NAMES: &[&str] = &[
    "attribute",
    "comment",
    "comment.documentation",
    "constant",
    "constant.builtin",
    "constructor",
    "embedded",
    "function",
    "function.builtin",
    "function.method",
    "keyword",
    "keyword.control",
    "label",
    "number",
    "operator",
    "property",
    "punctuation",
    "punctuation.bracket",
    "punctuation.delimiter",
    "punctuation.special",
    "string",
    "string.escape",
    "string.special",
    "tag",
    "type",
    "type.builtin",
    "variable",
    "variable.builtin",
    "variable.parameter",
    "boolean",
    "escape",
    "module",
    "namespace",
];
fn style(name: &str) -> Style {
    let color = match name.split('.').next().unwrap_or(name) {
        "comment" => Color::DarkGray,
        "keyword" => Color::LightMagenta,
        "string" | "escape" => Color::LightGreen,
        "constant" | "number" | "boolean" => Color::LightRed,
        "function" | "method" => Color::LightBlue,
        "type" | "constructor" | "tag" => Color::LightYellow,
        "attribute" | "property" | "label" | "module" | "namespace" => Color::LightCyan,
        "operator" | "punctuation" => Color::Gray,
        "variable" if name == "variable.builtin" => Color::LightCyan,
        "variable" if name == "variable.parameter" => Color::Yellow,
        _ => return Style::default(),
    };
    let s = Style::default().fg(color);
    if name.starts_with("comment") {
        s.add_modifier(Modifier::ITALIC)
    } else {
        s
    }
}
const KOTLIN_HIGHLIGHTS: &str = r#"; Kotlin-ng does not export a highlight query. Keep this minimal and
; exercise it against the pinned grammar in the lossless display tests.
[
 "class" "interface" "object" "fun" "val" "var" "typealias"
 "package" "import" "public" "private" "internal" "protected"
 "open" "abstract" "data" "sealed" "override" "suspend" "companion"
 "constructor" "init" "return" "if" "else" "when" "for" "while"
 "try" "catch" "finally" "throw" "in" "is" "as"
] @keyword
[(line_comment) (block_comment)] @comment
[(string_literal) (multiline_string_literal) (character_literal)] @string
[(number_literal) (float_literal)] @number
(annotation) @attribute
(function_declaration name: (identifier) @function)
(class_declaration name: (identifier) @type)
(object_declaration name: (identifier) @type)
(type_alias type: (identifier) @type)
(user_type (identifier) @type)
(variable_declaration (identifier) @property)
"#;

fn config(lang: Language) -> Result<HighlightConfiguration, String> {
    let (grammar, queries, locals): (tree_sitter::Language, String, &str) = match lang {
        Language::Rust => (
            tree_sitter_rust::LANGUAGE.into(),
            tree_sitter_rust::HIGHLIGHTS_QUERY.into(),
            "",
        ),
        Language::Python => (
            tree_sitter_python::LANGUAGE.into(),
            tree_sitter_python::HIGHLIGHTS_QUERY.into(),
            "",
        ),
        Language::Dart => (
            tree_sitter_dart::LANGUAGE.into(),
            tree_sitter_dart::HIGHLIGHTS_QUERY.into(),
            tree_sitter_dart::LOCALS_QUERY,
        ),
        Language::Swift => (
            tree_sitter_swift::LANGUAGE.into(),
            tree_sitter_swift::HIGHLIGHTS_QUERY.into(),
            "",
        ),
        Language::Kotlin => (
            tree_sitter_kotlin_ng::LANGUAGE.into(),
            KOTLIN_HIGHLIGHTS.into(),
            "",
        ),
        Language::JavaScript => (
            tree_sitter_javascript::LANGUAGE.into(),
            format!(
                "{}\n{}",
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_javascript::JSX_HIGHLIGHT_QUERY
            ),
            tree_sitter_javascript::LOCALS_QUERY,
        ),
        Language::TypeScript | Language::Tsx => {
            let grammar = if lang == Language::Tsx {
                tree_sitter_typescript::LANGUAGE_TSX.into()
            } else {
                tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
            };
            let jsx = if lang == Language::Tsx {
                tree_sitter_javascript::JSX_HIGHLIGHT_QUERY
            } else {
                ""
            };
            (
                grammar,
                format!(
                    "{}\n{}\n{}",
                    tree_sitter_javascript::HIGHLIGHT_QUERY,
                    jsx,
                    tree_sitter_typescript::HIGHLIGHTS_QUERY
                ),
                tree_sitter_typescript::LOCALS_QUERY,
            )
        }
    };
    // No embedded-language injection for the first version. That would
    // require a separate injection registry, not a best-effort guess.
    let mut cfg = HighlightConfiguration::new(grammar, lang.name(), &queries, "", locals)
        .map_err(|e| e.to_string())?;
    cfg.configure(NAMES);
    Ok(cfg)
}
type StyledLines = Vec<Vec<Span<'static>>>;
fn display(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\t' => out.push_str("    "),
            '\r' => {}
            c if c.is_control() => out.push('�'),
            c => out.push(c),
        }
    }
    out
}
fn append(lines: &mut StyledLines, text: &str, style: Style) {
    for (i, part) in text.split('\n').enumerate() {
        if i > 0 {
            lines.push(Vec::new());
        }
        if !part.is_empty() {
            lines
                .last_mut()
                .unwrap()
                .push(Span::styled(display(part), style));
        }
    }
}
fn finish(lines: &mut StyledLines, source: &str) {
    if source.ends_with('\n') && lines.len() > 1 {
        lines.pop();
    }
    if lines.is_empty() {
        lines.push(vec![]);
    }
}
fn plain(source: &str) -> StyledLines {
    let mut lines = vec![vec![]];
    append(&mut lines, source, Style::default());
    finish(&mut lines, source);
    lines
}
fn highlighted(
    highlighter: &mut Highlighter,
    cfg: &HighlightConfiguration,
    source: &str,
) -> Result<StyledLines, String> {
    let mut lines = vec![vec![]];
    let mut stack = Vec::new();
    let events = highlighter
        .highlight(cfg, source.as_bytes(), None, |_| None)
        .map_err(|e| e.to_string())?;
    let mut cursor = 0;
    for e in events {
        match e.map_err(|e| e.to_string())? {
            HighlightEvent::HighlightStart(h) => stack.push(h.0),
            HighlightEvent::HighlightEnd => {
                stack.pop();
            }
            HighlightEvent::Source { start, end } => {
                // Make sure partial parses cannot drop or duplicate text.
                if start != cursor {
                    return Err("Non-contiguous highlight ranges".into());
                }
                let raw = source.get(start..end).ok_or("Invalid highlight range")?;
                let s = stack
                    .last()
                    .and_then(|&i| NAMES.get(i))
                    .map(|n| style(n))
                    .unwrap_or_default();
                append(&mut lines, raw, s);
                cursor = end;
            }
        }
    }
    if cursor != source.len() {
        return Err("Incomplete highlight ranges".into());
    }
    finish(&mut lines, source);
    Ok(lines)
}
struct Cached {
    path: String,
    revision: u64,
    lines: StyledLines,
    warning: Option<String>,
}
pub struct PreviewCache {
    configs: BTreeMap<Language, Result<HighlightConfiguration, String>>,
    highlighter: Highlighter,
    current: Option<Cached>,
}
impl Default for PreviewCache {
    fn default() -> Self {
        Self {
            configs: BTreeMap::new(),
            highlighter: Highlighter::new(),
            current: None,
        }
    }
}
impl PreviewCache {
    pub fn reset(&mut self) {
        self.current = None;
    }
    fn prepare(&mut self, path: &str, revision: u64, source: &str) {
        if self
            .current
            .as_ref()
            .is_some_and(|c| c.path == path && c.revision == revision)
        {
            return;
        }
        let mut warning = None;
        let lines = if let Some(lang) = Language::from_path(Path::new(path)) {
            let cfg = self.configs.entry(lang).or_insert_with(|| config(lang));
            match cfg
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|cfg| highlighted(&mut self.highlighter, cfg, source))
            {
                Ok(lines) => lines,
                Err(e) => {
                    warning = Some(format!("Syntax highlighting unavailable: {e}"));
                    plain(source)
                }
            }
        } else {
            plain(source)
        };
        self.current = Some(Cached {
            path: path.into(),
            revision,
            lines,
            warning,
        });
    }
    pub fn render(
        &mut self,
        path: &str,
        revision: u64,
        source: &str,
        first: usize,
        last: usize,
    ) -> Vec<Line<'static>> {
        self.prepare(path, revision, source);
        let c = self.current.as_ref().unwrap();
        let mut out = Vec::new();
        if let Some(w) = &c.warning {
            out.push(Line::styled(w.clone(), Style::default().fg(Color::Yellow)));
        }
        let len = c.lines.len();
        if len == 0 {
            return out;
        }
        let first = first.clamp(1, len);
        let last = last.clamp(first, len);
        let visible_end = last.min(first.saturating_add(399));
        let begin = first.saturating_sub(3).max(1);
        let end = if visible_end == last {
            (visible_end + 3).min(len)
        } else {
            visible_end
        };
        let width = end.to_string().len().max(4);
        for i in begin..=end {
            let selected = (first..=visible_end).contains(&i);
            let gutter = if selected {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            let marker = if selected { "▏" } else { " " };
            let mut spans = vec![Span::styled(format!("{marker}{i:>width$}  "), gutter)];
            spans.extend(c.lines[i - 1].iter().cloned());
            out.push(Line::from(spans));
        }
        if visible_end < last {
            out.push(Line::styled(
                format!("… {} more selected lines", last - visible_end),
                Style::default().fg(Color::DarkGray),
            ));
        }
        out
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grammar_queries_and_lossless_display() {
        for (lang, src, word, expected) in [
            (
                Language::Rust,
                "fn hello() { let text = \"日本語\"; }\n",
                "fn",
                Color::LightMagenta,
            ),
            (
                Language::Dart,
                "void main() { final text = \"日本語\"; }\n",
                "final",
                Color::LightMagenta,
            ),
            (
                Language::Swift,
                "func hi() { let text = \"日本語\" }\n",
                "let",
                Color::LightMagenta,
            ),
            (
                Language::Kotlin,
                "fun hi() { val text = \"日本語\" }\n",
                "fun",
                Color::LightMagenta,
            ),
            (
                Language::Python,
                "def hi():\n\treturn \"日本語\"\n",
                "def",
                Color::LightMagenta,
            ),
            (
                Language::JavaScript,
                "const App = () => <div>hi</div>;\n",
                "const",
                Color::LightMagenta,
            ),
            (
                Language::TypeScript,
                "const value: string = \"日本語\";\n",
                "const",
                Color::LightMagenta,
            ),
            (
                Language::Tsx,
                "const App = (): JSX.Element => <button>ok</button>;\n",
                "const",
                Color::LightMagenta,
            ),
        ] {
            let cfg = config(lang).unwrap_or_else(|e| panic!("{lang:?}: {e}"));
            let lines = highlighted(&mut Highlighter::new(), &cfg, src).unwrap();
            let actual = lines
                .iter()
                .map(|l| l.iter().map(|s| s.content.as_ref()).collect::<String>())
                .collect::<Vec<_>>();
            assert_eq!(
                actual,
                src.lines().map(display).collect::<Vec<_>>(),
                "{lang:?}"
            );
            assert!(
                lines
                    .iter()
                    .flatten()
                    .any(|s| s.content.as_ref() == word && s.style.fg == Some(expected)),
                "{lang:?} no keyword: {lines:?}"
            );
            assert!(
                lines
                    .iter()
                    .flatten()
                    .any(|s| s.style.fg == Some(Color::LightGreen)
                        || s.style.fg == Some(Color::LightYellow)),
                "{lang:?} no string/tag/type"
            );
        }
    }
    #[test]
    fn ranges_context_and_revision() {
        let mut c = PreviewCache::default();
        let text = "let a=1;\nlet b=2;\nlet c=3;\nlet d=4;\nlet e=5;\nlet f=6;\nlet g=7;";
        let lines = c.render("x.js", 1, text, 4, 4);
        assert_eq!(lines.len(), 7);
        assert!(lines[3].spans[0].content.starts_with("▏"));
        assert!(!lines[2].spans[0].content.starts_with("▏"));
        let new = c.render("x.js", 2, "const updated=1;", 1, 1);
        assert!(
            new.iter()
                .any(|l| l.spans.iter().any(|s| s.content.contains("updated")))
        );
    }
    #[test]
    fn multiline_and_controls() {
        let src = "/* 日本語\r\n comment */\nconst a = \"x\";\n";
        let cfg = config(Language::JavaScript).unwrap();
        let lines = highlighted(&mut Highlighter::new(), &cfg, src).unwrap();
        assert_eq!(lines.len(), 3);
        assert_eq!(
            lines[1]
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>(),
            " comment */"
        );
        assert!(!display("x\u{1b}y").contains('\u{1b}'));
    }
}
