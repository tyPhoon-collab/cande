use ratatui::layout::Rect;

/// A main canvas plus one optional inspector. Narrow terminals use a single
/// canvas; toggling the inspector replaces it without changing navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Workspace {
    pub main: Option<Rect>,
    pub inspector: Option<Rect>,
}

/// What the user is exploring determines which pane needs the most space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WorkspaceRole {
    Overview,
    Source,
    Graph,
}

impl Workspace {
    pub fn new(area: Rect, flipped: bool, role: WorkspaceRole) -> Self {
        let graph = role == WorkspaceRole::Graph;
        let wide = area.width >= if graph { 112 } else { 76 } && area.height >= 10;
        // A tall graph keeps the entire width for its relationships and code.
        // Short, wide terminals can retain a side inspector; compact terminals
        // still have the existing single-pane toggle.
        let stacked =
            graph && area.width >= 76 && (area.height >= 20 || (area.height >= 16 && !wide));
        if wide || stacked {
            if flipped {
                return Self {
                    main: Some(area),
                    inspector: None,
                };
            }
            if !stacked {
                let width = match role {
                    WorkspaceRole::Source => area.width - (area.width / 3).max(28),
                    _ => (area.width / 3).clamp(28, 48),
                };
                return Self {
                    main: Some(Rect::new(area.x, area.y, area.width - width, area.height)),
                    inspector: Some(Rect::new(area.right() - width, area.y, width, area.height)),
                };
            }
            let height = if area.height >= 20 {
                area.height / 2
            } else {
                area.height / 3
            };
            return Self {
                main: Some(Rect::new(area.x, area.y, area.width, area.height - height)),
                inspector: Some(Rect::new(
                    area.x,
                    area.bottom() - height,
                    area.width,
                    height,
                )),
            };
        }
        if flipped {
            Self {
                main: None,
                inspector: Some(area),
            }
        } else {
            Self {
                main: Some(area),
                inspector: None,
            }
        }
    }
}

/// Graph columns are a projection, not three permanently visible panes.
/// On small terminals only their focused column is drawn.
pub(super) fn graph_columns(area: Rect, focus: usize) -> [Rect; 5] {
    let mut columns = [Rect::default(); 5];
    if area.width < 64 {
        columns[focus.min(2) * 2] = area;
        return columns;
    }
    let side = (area.width - 6) / 3;
    let center = area.width - 6 - side * 2;
    let mut x = area.x;
    for (i, width) in [side, 3, center, 3, side].into_iter().enumerate() {
        columns[i] = Rect::new(x, area.y, width, area.height);
        x += width;
    }
    columns
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_gets_priority_without_shrinking_the_overview() {
        let wide = Rect::new(0, 3, 120, 24);
        let overview = Workspace::new(wide, false, WorkspaceRole::Overview);
        assert_eq!(overview.main.unwrap().width, 80);
        assert_eq!(overview.inspector.unwrap().width, 40);
        let source = Workspace::new(wide, false, WorkspaceRole::Source);
        assert_eq!(source.main.unwrap().width, 40);
        assert_eq!(source.inspector.unwrap().width, 80);
        assert_eq!(source.main.unwrap().right(), source.inspector.unwrap().x);
        let large = Workspace::new(Rect::new(0, 0, 200, 30), false, WorkspaceRole::Source);
        assert!(large.inspector.unwrap().width > 100);
        let threshold = Workspace::new(Rect::new(0, 0, 76, 16), false, WorkspaceRole::Source);
        assert_eq!(threshold.main.unwrap().width, 28);
        assert_eq!(threshold.inspector.unwrap().width, 48);
        assert_eq!(
            Workspace::new(wide, true, WorkspaceRole::Source).main,
            Some(wide)
        );
        let narrow = Rect::new(0, 3, 60, 16);
        assert_eq!(
            Workspace::new(narrow, false, WorkspaceRole::Source).main,
            Some(narrow)
        );
        assert_eq!(
            Workspace::new(narrow, true, WorkspaceRole::Source).inspector,
            Some(narrow)
        );
    }

    #[test]
    fn graph_and_source_share_full_width_when_height_allows() {
        for width in [76, 112, 160] {
            let area = Rect::new(0, 3, width, 24);
            let panes = Workspace::new(area, false, WorkspaceRole::Graph);
            let main = panes.main.unwrap();
            let source = panes.inspector.unwrap();
            assert_eq!(main.width, width);
            assert_eq!(source.width, width);
            assert_eq!(main.height, 12);
            assert_eq!(source.height, 12);
            assert_eq!(main.bottom(), source.y);
            assert_eq!(source.bottom(), area.bottom());
            assert!(graph_columns(main, 1)[0].width > 0);
            assert_eq!(
                Workspace::new(area, true, WorkspaceRole::Graph).main,
                Some(area)
            );
        }
        let short = Rect::new(0, 0, 120, 12);
        let panes = Workspace::new(short, false, WorkspaceRole::Graph);
        assert_eq!(panes.main.unwrap().right(), panes.inspector.unwrap().x);
        let narrow = Rect::new(0, 0, 60, 24);
        assert_eq!(
            Workspace::new(narrow, true, WorkspaceRole::Graph).inspector,
            Some(narrow)
        );
    }

    #[test]
    fn inspector_is_responsive_and_reversible() {
        let wide = Rect::new(0, 3, 120, 24);
        let panes = Workspace::new(wide, false, WorkspaceRole::Overview);
        assert_eq!(panes.main.unwrap().right(), panes.inspector.unwrap().x);
        assert!(panes.main.unwrap().width > panes.inspector.unwrap().width);
        assert_eq!(
            Workspace::new(wide, true, WorkspaceRole::Overview).main,
            Some(wide)
        );
        let narrow = Rect::new(0, 3, 60, 16);
        assert_eq!(
            Workspace::new(narrow, false, WorkspaceRole::Overview).main,
            Some(narrow)
        );
        assert_eq!(
            Workspace::new(narrow, true, WorkspaceRole::Overview).inspector,
            Some(narrow)
        );
        let graph = Rect::new(0, 3, 80, 20);
        let panes = Workspace::new(graph, false, WorkspaceRole::Graph);
        assert_eq!(panes.main.unwrap().bottom(), panes.inspector.unwrap().y);
        for focus in 0..3 {
            let cols = graph_columns(narrow, focus);
            assert_eq!(cols[focus * 2], narrow);
            assert_eq!(cols.iter().filter(|r| r.width > 0).count(), 1);
        }
    }
}
