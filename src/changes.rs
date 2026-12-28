//! Read-only, current-side Git hunk evidence. This does not compare API signatures
//! or infer runtime impact; deleted entities are not present in the current graph.
use crate::model::{Graph, Id, Kind, Location};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    process::Command,
};

#[derive(Debug, Default)]
pub struct ChangeLens {
    pub files: usize,
    pub unindexed: usize,
    pub stale: usize,
    pub without_current_lines: usize,
    pub matches: BTreeMap<Id, Vec<Id>>,
    lines: BTreeMap<String, Lines>,
    stale_paths: BTreeSet<String>,
}

fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new("git")
        .current_dir(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(["--literal-pathspecs", "-c", "core.fsmonitor=false"])
        .args(args)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        return Err(format!("git exited {}", out.status));
    }
    Ok(out.stdout)
}
fn paths(bytes: Vec<u8>) -> Result<BTreeSet<String>, String> {
    let data = String::from_utf8(bytes).map_err(|_| "Git paths are not UTF-8")?;
    Ok(data
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect())
}
fn current_range(line: &[u8]) -> Option<(usize, usize)> {
    let line = std::str::from_utf8(line).ok()?;
    let hunk = line.strip_prefix("@@ -")?;
    let (_, next) = hunk.split_once(" +")?;
    let (range, _) = next.split_once(" @@")?;
    let (start, count) = range.split_once(',').unwrap_or((range, "1"));
    let (start, count) = (start.parse::<usize>().ok()?, count.parse::<usize>().ok()?);
    (count > 0 && start > 0).then(|| (start, start.saturating_add(count.saturating_sub(1))))
}

// Git uses C quoting for control/non-ASCII bytes and an extra tab after
// unquoted paths containing spaces. Read the current-side patch header,
// never the ambiguous space-separated "diff --git" paths.
fn patch_path(raw: &[u8]) -> Result<Option<String>, String> {
    if raw == b"/dev/null" {
        return Ok(None);
    }
    let invalid = || "Invalid current-side Git patch path".to_owned();
    let mut bytes = Vec::new();
    if raw.first() == Some(&b'"') {
        let mut input = raw.iter().copied().skip(1);
        loop {
            match input.next().ok_or_else(invalid)? {
                b'"' => {
                    if input.any(|b| b != b'\t') {
                        return Err(invalid());
                    }
                    break;
                }
                b'\\' => {
                    let escaped = input.next().ok_or_else(invalid)?;
                    let decoded = match escaped {
                        b'a' => 7,
                        b'b' => 8,
                        b't' => 9,
                        b'n' => 10,
                        b'v' => 11,
                        b'f' => 12,
                        b'r' => 13,
                        b'\\' | b'"' => escaped,
                        b'0'..=b'3' => {
                            let mut value = escaped - b'0';
                            for _ in 0..2 {
                                let next = input
                                    .next()
                                    .filter(|b| matches!(b, b'0'..=b'7'))
                                    .ok_or_else(invalid)?;
                                value = value * 8 + (next - b'0');
                            }
                            value
                        }
                        _ => return Err(invalid()),
                    };
                    bytes.push(decoded);
                }
                other => bytes.push(other),
            }
        }
    } else {
        bytes.extend_from_slice(raw.strip_suffix(b"\t").unwrap_or(raw));
    }
    let path = bytes.strip_prefix(b"b/").ok_or_else(invalid)?;
    Ok(Some(
        String::from_utf8(path.to_vec()).map_err(|_| "Git paths are not UTF-8")?,
    ))
}

type RangeMap = BTreeMap<String, Vec<(usize, usize)>>;

fn patch_ranges(diff: &[u8]) -> Result<RangeMap, String> {
    let mut result = RangeMap::new();
    let mut current = None;
    let mut header = false;
    for line in diff.split(|&b| b == b'\n') {
        if line.starts_with(b"diff --git ") {
            current = None;
            header = true;
        } else if header && let Some(path) = line.strip_prefix(b"+++ ") {
            current = patch_path(path)?;
            header = false;
        } else if line.starts_with(b"@@ -") {
            if let (Some(path), Some(range)) = (&current, current_range(line)) {
                result.entry(path.clone()).or_default().push(range);
            }
            header = false;
        }
    }
    Ok(result)
}

// Bound the argument size for repositories with many paths. One patch per
// batch rather than one subprocess per file; literal pathspecs remain in force.
fn tracked_ranges(root: &Path, selected: &[&str]) -> Result<RangeMap, String> {
    let mut result = BTreeMap::new();
    let mut start = 0;
    while start < selected.len() {
        let mut end = start;
        let mut bytes = 0;
        while end < selected.len() {
            let size = selected[end].len() + 1;
            if end > start && bytes + size > 16_000 {
                break;
            }
            bytes += size;
            end += 1;
        }
        let batch = &selected[start..end];
        let mut args = vec![
            "-c",
            "core.quotePath=true",
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--relative",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--line-prefix=",
            "--unified=0",
            "--output-indicator-new=+",
            "--output-indicator-old=-",
            "--output-indicator-context= ",
            "HEAD",
            "--",
        ];
        args.extend_from_slice(batch);
        for (path, ranges) in patch_ranges(&git(root, &args)?)? {
            if !batch.contains(&path.as_str()) {
                return Err("Unexpected path in Git patch".into());
            }
            result.insert(path, ranges);
        }
        start = end;
    }
    Ok(result)
}
#[derive(Debug)]
enum Lines {
    All,
    Ranges(Vec<(usize, usize)>),
}
impl Lines {
    fn overlaps(&self, loc: &Location) -> bool {
        match self {
            Self::All => true,
            Self::Ranges(ranges) => ranges
                .iter()
                .any(|&(a, b)| a <= loc.end_line && b >= loc.line),
        }
    }
}
impl ChangeLens {
    // Current-side Git additions/modifications, not deletions or churn history.
    // Stale evidence is unknown, never an assumed zero.
    pub fn changed_line_count(&self, loc: &Location) -> Option<usize> {
        if self.stale_paths.contains(&loc.path) {
            return None;
        }
        Some(self.ranges_for(loc).iter().map(|&(a, b)| b - a + 1).sum())
    }
    pub fn ranges_for(&self, loc: &Location) -> Vec<(usize, usize)> {
        match self.lines.get(&loc.path) {
            Some(Lines::All) => vec![(loc.line, loc.end_line)],
            Some(Lines::Ranges(ranges)) => ranges
                .iter()
                .filter_map(|&(a, b)| {
                    let (a, b) = (a.max(loc.line), b.min(loc.end_line));
                    (a <= b).then_some((a, b))
                })
                .collect(),
            None => vec![],
        }
    }
    pub fn load(root: &Path, graph: &Graph) -> Result<Self, String> {
        let tracked = paths(git(
            root,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--relative",
                "--name-only",
                "-z",
                "HEAD",
                "--",
            ],
        )?)?;
        let untracked = paths(git(
            root,
            &[
                "ls-files",
                "--others",
                "--exclude-standard",
                "-z",
                "--",
                ".",
            ],
        )?)?;
        let mut result = Self {
            files: tracked.union(&untracked).count(),
            ..Self::default()
        };
        let indexed_tracked: Vec<_> = tracked
            .difference(&untracked)
            .filter(|p| graph.source_revisions.contains_key(*p))
            .map(String::as_str)
            .collect();
        let mut tracked_changes = tracked_ranges(root, &indexed_tracked)?;
        let mut lines = BTreeMap::new();
        for path in tracked.union(&untracked) {
            if !graph.source_revisions.contains_key(path) {
                result.unindexed += 1;
                continue;
            }
            let current = if untracked.contains(path) {
                Lines::All
            } else {
                let ranges = tracked_changes.remove(path).unwrap_or_default();
                if ranges.is_empty() {
                    result.without_current_lines += 1;
                }
                Lines::Ranges(ranges)
            };
            if !fs::read_to_string(root.join(path)).is_ok_and(|s| graph.source_is_current(path, &s))
            {
                result.stale += 1;
                result.stale_paths.insert(path.to_owned());
                continue;
            }
            lines.insert(path.to_owned(), current);
        }
        result.matches = match_interfaces(graph, &lines);
        result.lines = lines;
        Ok(result)
    }
}
fn match_interfaces(graph: &Graph, lines: &BTreeMap<String, Lines>) -> BTreeMap<Id, Vec<Id>> {
    let touched = |id: Id| {
        graph.nodes()[id].location.as_ref().is_some_and(|loc| {
            lines
                .get(&loc.path)
                .is_some_and(|ranges| ranges.overlaps(loc))
        })
    };
    graph
        .of_kind(Kind::Interface)
        .into_iter()
        .filter_map(|id| {
            let mut evidence: Vec<_> = graph
                .interface_children(id)
                .into_iter()
                .filter(|&s| touched(s))
                .collect();
            if touched(id) && evidence.is_empty() {
                evidence.push(id);
            }
            (!evidence.is_empty()).then_some((id, evidence))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_current_side_hunks_count() {
        let patch = b"@@ -2,3 +2,0 @@\n-foo\n@@ -8 +5,2 @@\n+bar\n+baz\n@@ -10 +9 @@\n+new\n+@@ -3 +999 @@\n";
        assert_eq!(
            patch
                .split(|&b| b == b'\n')
                .filter_map(current_range)
                .collect::<Vec<_>>(),
            vec![(5, 6), (9, 9)]
        );
    }
    #[test]
    fn batched_patch_respects_current_path_and_quoted_bytes() {
        let patch = b"diff --git a/with space.ts b/with space.ts\n--- a/with space.ts\t\n+++ b/with space.ts\t\n@@ -1 +2,2 @@\n-a\n+++ b/fake.ts\n+@@ -1 +999 @@\ndiff --git \"a/\\303\\251.ts\" \"b/\\303\\251.ts\"\n--- \"a/\\303\\251.ts\"\n+++ \"b/\\303\\251.ts\"\n@@ -2 +7 @@\n+x\ndiff --git a/deleted.ts b/deleted.ts\n--- a/deleted.ts\n+++ /dev/null\n@@ -2 +0,0 @@\n-x\n";
        assert_eq!(
            patch_ranges(patch).unwrap(),
            BTreeMap::from([
                ("with space.ts".into(), vec![(2, 3)]),
                ("é.ts".into(), vec![(7, 7)]),
            ])
        );
        assert_eq!(
            patch_path(b"\"b/line\\nname.ts\"").unwrap(),
            Some("line\nname.ts".into())
        );
        assert!(patch_path(b"\"b/unterminated").is_err());
    }
    #[test]
    fn match_only_overlapping_interface_sites() {
        let mut g = Graph::new("demo".into());
        let a = g.add(Kind::Interface, "a".into(), String::new(), None);
        let b = g.add(Kind::Interface, "b".into(), String::new(), None);
        let site = |line| {
            Some(Location {
                path: "ipc.ts".into(),
                line,
                end_line: line + 2,
            })
        };
        let s = g.add(
            Kind::InterfaceSite,
            "handler".into(),
            String::new(),
            site(10),
        );
        let t = g.add(Kind::InterfaceSite, "other".into(), String::new(), site(30));
        g.link(a, s, crate::model::Relation::Contains);
        g.link(b, t, crate::model::Relation::Contains);
        let lines = BTreeMap::from([("ipc.ts".into(), Lines::Ranges(vec![(12, 13)]))]);
        assert_eq!(match_interfaces(&g, &lines), BTreeMap::from([(a, vec![s])]));
        let all = BTreeMap::from([("ipc.ts".into(), Lines::All)]);
        assert_eq!(match_interfaces(&g, &all).len(), 2);
    }
    #[test]
    fn git_worktree_evidence_uses_current_index_and_untracked() {
        let root = std::env::temp_dir().join(format!("cande-change-lens-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let run = |args: &[&str]| {
            let out = Command::new("git")
                .current_dir(&root)
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "user.name=Cande Test",
                    "-c",
                    "user.email=test@example.invalid",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(&["init", "--template="]);
        fs::write(root.join("with space.ts"), "a\nb\nc\n").unwrap();
        fs::write(root.join("deleted.ts"), "gone\n").unwrap();
        fs::write(root.join("é.ts"), "u\nv\nw\n").unwrap();
        run(&["add", "--", "with space.ts", "deleted.ts", "é.ts"]);
        run(&["commit", "-m", "fixture"]);
        fs::write(root.join("with space.ts"), "a\nB\nc\n").unwrap();
        run(&["add", "--", "with space.ts"]);
        fs::write(root.join("with space.ts"), "a\nB\nC\n").unwrap();
        fs::remove_file(root.join("deleted.ts")).unwrap();
        fs::write(root.join("new.ts"), "new\n").unwrap();
        fs::write(root.join("é.ts"), "U\nv\nw\n").unwrap();
        let mut g = Graph::new("demo".into());
        for (path, source) in [
            ("with space.ts", "a\nB\nC\n"),
            ("new.ts", "new\n"),
            ("é.ts", "U\nv\nw\n"),
        ] {
            g.source_revisions
                .insert(path.into(), crate::model::source_revision(source));
        }
        let mut ids = vec![];
        for (path, line) in [
            ("with space.ts", 1),
            ("with space.ts", 2),
            ("with space.ts", 3),
            ("new.ts", 1),
        ] {
            ids.push(g.add(
                Kind::Interface,
                format!("{path}:{line}"),
                String::new(),
                Some(Location {
                    path: path.into(),
                    line,
                    end_line: line,
                }),
            ));
        }
        let lens = ChangeLens::load(&root, &g).unwrap();
        assert_eq!(lens.files, 4);
        assert_eq!(
            lens.ranges_for(&Location {
                path: "é.ts".into(),
                line: 1,
                end_line: 3
            }),
            vec![(1, 1)]
        );
        assert_eq!(lens.unindexed, 1);
        assert_eq!(lens.matches.keys().copied().collect::<Vec<_>>(), ids[1..]);
        assert_eq!(
            lens.ranges_for(g.nodes()[ids[1]].location.as_ref().unwrap()),
            vec![(2, 2)]
        );
        fs::write(root.join("with space.ts"), "a\nX\nC\n").unwrap();
        let stale = ChangeLens::load(&root, &g).unwrap();
        assert_eq!(stale.stale, 1);
        assert_eq!(
            stale.changed_line_count(g.nodes()[ids[1]].location.as_ref().unwrap()),
            None
        );
        assert_eq!(
            stale.changed_line_count(g.nodes()[ids[3]].location.as_ref().unwrap()),
            Some(1)
        );
        assert_eq!(
            stale.matches.keys().copied().collect::<Vec<_>>(),
            vec![ids[3]]
        );
    }
}
