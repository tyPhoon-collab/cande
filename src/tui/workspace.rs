use ratatui::layout::Rect;

/// A main canvas plus one optional inspector. Narrow terminals use a single
/// canvas; toggling the inspector replaces it without changing navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Workspace {
    pub main: Option<Rect>,
    pub inspector: Option<Rect>,
}

impl Workspace {
    pub fn new(area: Rect, flipped: bool, graph: bool) -> Self {
        let wide = area.width >= if graph { 112 } else { 76 } && area.height >= 10;
        let stacked = graph && area.width >= 76 && area.height >= 16 && !wide;
        if wide || stacked {
            if flipped {
                return Self {
                    main: Some(area),
                    inspector: None,
                };
            }
            if wide {
                let width = (area.width / 3).clamp(28, 48);
                return Self {
                    main: Some(Rect::new(area.x, area.y, area.width - width, area.height)),
                    inspector: Some(Rect::new(area.right() - width, area.y, width, area.height)),
                };
            }
            let height = area.height / 3;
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
    fn inspector_is_responsive_and_reversible() {
        let wide = Rect::new(0, 3, 120, 24);
        let panes = Workspace::new(wide, false, false);
        assert_eq!(panes.main.unwrap().right(), panes.inspector.unwrap().x);
        assert!(panes.main.unwrap().width > panes.inspector.unwrap().width);
        assert_eq!(Workspace::new(wide, true, false).main, Some(wide));
        let narrow = Rect::new(0, 3, 60, 16);
        assert_eq!(Workspace::new(narrow, false, false).main, Some(narrow));
        assert_eq!(Workspace::new(narrow, true, false).inspector, Some(narrow));
        let graph = Rect::new(0, 3, 80, 20);
        let panes = Workspace::new(graph, false, true);
        assert_eq!(panes.main.unwrap().bottom(), panes.inspector.unwrap().y);
        for focus in 0..3 {
            let cols = graph_columns(narrow, focus);
            assert_eq!(cols[focus * 2], narrow);
            assert_eq!(cols.iter().filter(|r| r.width > 0).count(), 1);
        }
    }
}
