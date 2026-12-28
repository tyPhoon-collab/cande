//! Default keyboard contract. Dispatch and on-screen hints share this table.
use crossterm::event::{KeyCode as K, KeyEvent, KeyEventKind, KeyModifiers as M};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Cmd {
    Quit,
    Help,
    Back,
    Close,
    Open,
    Up,
    Down,
    Left,
    Right,
    Next,
    Prev,
    PageUp,
    PageDown,
    Home,
    End,
    Map,
    Entry,
    Interfaces,
    Changes,
    NextView,
    PrevView,
    Search,
    Inspector,
    Graph,
    Imports,
    Depends,
    UsedBy,
    Overview,
    Editor,
    Refresh,
}

struct Binding {
    cmd: Cmd,
    keys: &'static [K],
    label: &'static str,
    description: &'static str,
}

const fn binding(
    cmd: Cmd,
    keys: &'static [K],
    label: &'static str,
    description: &'static str,
) -> Binding {
    Binding {
        cmd,
        keys,
        label,
        description,
    }
}

use Cmd::*;
const BINDINGS: &[Binding] = &[
    binding(Up, &[K::Up, K::Char('k')], "↑/k", "Move up / scroll"),
    binding(Down, &[K::Down, K::Char('j')], "↓/j", "Move down / scroll"),
    binding(Left, &[K::Left, K::Char('h')], "←/h", "Move left"),
    binding(Right, &[K::Right, K::Char('l')], "→/l", "Move right"),
    binding(Open, &[K::Enter], "Enter", "Open selection"),
    binding(Back, &[K::Backspace], "Backspace", "Back one level"),
    binding(Close, &[K::Esc], "Esc", "Close overlay / details"),
    binding(Next, &[K::Tab], "Tab", "Next item (including tiny tiles)"),
    binding(Prev, &[K::BackTab], "Shift+Tab", "Previous item"),
    binding(PageUp, &[K::PageUp], "PgUp", "Previous page"),
    binding(PageDown, &[K::PageDown], "PgDn", "Next page"),
    binding(Home, &[K::Home], "Home", "First item / top"),
    binding(End, &[K::End], "End", "Last item / bottom"),
    binding(Map, &[K::Char('1')], "1", "Structure map"),
    binding(Entry, &[K::Char('2')], "2", "Entrypoints"),
    binding(Interfaces, &[K::Char('3')], "3", "Interfaces"),
    binding(Changes, &[K::Char('4')], "4", "Changes"),
    binding(PrevView, &[K::Char('[')], "[", "Previous view"),
    binding(NextView, &[K::Char(']')], "]", "Next view"),
    binding(Search, &[K::Char('/')], "/", "Search project"),
    binding(Inspector, &[K::Char('i')], "i", "Toggle inspector"),
    binding(
        Graph,
        &[K::Char('g')],
        "g",
        "Open / close relationship graph",
    ),
    binding(
        Imports,
        &[K::Char('m')],
        "m",
        "Imports of interface evidence",
    ),
    binding(Depends, &[K::Char('d')], "d", "Dependencies"),
    binding(UsedBy, &[K::Char('u')], "u", "Dependents"),
    binding(Overview, &[K::Char('b')], "b", "Restore overview"),
    binding(Editor, &[K::Char('e')], "e", "Open source in editor"),
    binding(Refresh, &[K::Char('r')], "r", "Re-index project"),
    binding(Help, &[K::Char('?'), K::F(1)], "? / F1", "Keyboard help"),
    binding(Quit, &[K::Char('q')], "q / Ctrl+C", "Quit Cande"),
];

pub(super) fn accepts_text(key: KeyEvent) -> bool {
    matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat)
        && matches!(key.modifiers, M::NONE | M::SHIFT)
}

pub(super) fn decode(key: KeyEvent) -> Option<Cmd> {
    if key.kind == KeyEventKind::Release {
        return None;
    }
    if key.code == K::Char('c') && key.modifiers == M::CONTROL {
        return (key.kind == KeyEventKind::Press).then_some(Quit);
    }
    let code = match (key.code, key.modifiers) {
        (K::BackTab | K::Tab, M::SHIFT) => K::BackTab,
        (K::Char('?'), M::SHIFT) => K::Char('?'),
        (code, M::NONE) => code,
        _ => return None,
    };
    let cmd = BINDINGS.iter().find(|b| b.keys.contains(&code))?.cmd;
    if key.kind == KeyEventKind::Repeat
        && !matches!(
            cmd,
            Up | Down | Left | Right | Next | Prev | PageUp | PageDown | Home | End | Back
        )
    {
        return None;
    }
    Some(cmd)
}

pub(super) fn label(cmd: Cmd) -> &'static str {
    BINDINGS.iter().find(|b| b.cmd == cmd).unwrap().label
}

pub(super) fn help() -> impl Iterator<Item = String> {
    BINDINGS
        .iter()
        .map(|b| format!("{:<13} {}", b.label, b.description))
}

pub(super) fn hint(cmd: Cmd, description: &str) -> String {
    format!("{} {description}", label(cmd))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bindings_are_unique_and_modifier_safe() {
        for (i, b) in BINDINGS.iter().enumerate() {
            for &code in b.keys {
                assert_eq!(decode(KeyEvent::new(code, M::NONE)), Some(b.cmd));
                assert!(
                    BINDINGS[..i]
                        .iter()
                        .all(|other| !other.keys.contains(&code))
                );
                assert_eq!(decode(KeyEvent::new(code, M::ALT)), None);
            }
        }
        assert_eq!(decode(KeyEvent::new(K::Tab, M::SHIFT)), Some(Prev));
        assert_eq!(decode(KeyEvent::new(K::BackTab, M::SHIFT)), Some(Prev));
        assert_eq!(decode(KeyEvent::new(K::Char('?'), M::SHIFT)), Some(Help));
        assert_eq!(decode(KeyEvent::new(K::Char('e'), M::CONTROL)), None);
        assert_eq!(
            decode(KeyEvent::new_with_kind(
                K::Char('e'),
                M::NONE,
                KeyEventKind::Repeat
            )),
            None
        );
        assert_eq!(
            decode(KeyEvent::new_with_kind(
                K::Down,
                M::NONE,
                KeyEventKind::Repeat
            )),
            Some(Down)
        );
        assert_eq!(
            decode(KeyEvent::new_with_kind(
                K::Down,
                M::NONE,
                KeyEventKind::Release
            )),
            None
        );
    }
}
