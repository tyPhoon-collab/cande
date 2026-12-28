//! Source-manifest launcher declarations; no Gradle invocation or manifest merge.
use super::{Candidate, Config, Context, LaunchProvider, unique};
use crate::model::{Evidence, Id};
use roxmltree::{Document, Node};
use std::path::Path;

const ANDROID: &str = "http://schemas.android.com/apk/res/android";
const MAIN: &str = "android.intent.action.MAIN";
const LAUNCHER: &str = "android.intent.category.LAUNCHER";

pub(super) struct Android;

fn qualified_name(name: &str) -> bool {
    name.split('.').all(|part| {
        let mut chars = part.chars();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn name_of<'a, 'input>(node: Node<'a, 'input>) -> Option<&'a str> {
    node.attribute((ANDROID, "name"))
}

fn tag_is(node: Node<'_, '_>, tag: &str) -> bool {
    node.is_element() && node.tag_name().namespace().is_none() && node.tag_name().name() == tag
}

fn child_tag<'a, 'input>(
    node: Node<'a, 'input>,
    tag: &'a str,
) -> impl Iterator<Item = Node<'a, 'input>> + 'a {
    node.children().filter(move |n| tag_is(*n, tag))
}

fn evidence(c: &Config<'_>, node: Node<'_, '_>, field: &str, value: &str) -> Evidence {
    Evidence {
        path: c.path.to_string_lossy().into_owned(),
        line: Some(node.document().text_pos_at(node.range().start).row as usize),
        field: field.into(),
        value: value.into(),
    }
}

fn namespace(c: &Config<'_>, root: Node<'_, '_>, ctx: &Context<'_>) -> Option<Evidence> {
    // Conventional Android source-set path, not an inferred variant graph.
    let dir = c.dir();
    if let Some(src) = dir
        .parent()
        .filter(|p| p.file_name().is_some_and(|n| n == "src"))
    {
        let gradle = src.parent()?.join("build.gradle.kts");
        if let Some((value, line)) = ctx.namespaces.get(&gradle) {
            return qualified_name(value).then(|| Evidence {
                path: gradle.to_string_lossy().into_owned(),
                line: Some(*line),
                field: "android.namespace".into(),
                value: value.clone(),
            });
        }
        // A present but unevaluable Kotlin Gradle script may override the package.
        if ctx.modules.contains_key(&gradle) {
            return None;
        }
    }
    root.attribute("package")
        .filter(|p| qualified_name(p))
        .map(|p| evidence(c, root, "manifest.package", p))
}

fn expand(raw: &str, namespace: Option<&Evidence>) -> Option<String> {
    let absolute = if let Some(short) = raw.strip_prefix('.') {
        format!("{}.{}", namespace?.value, short)
    } else if !raw.contains('.') {
        format!("{}.{}", namespace?.value, raw)
    } else {
        raw.into()
    };
    qualified_name(&absolute).then_some(absolute)
}

fn class_target(c: &Config<'_>, ctx: &Context<'_>, name: &str) -> Option<Id> {
    // Same manifest source set only. No guessing based on file or simple class name.
    unique(ctx.classes.get(name)?.iter().copied().filter(|&id| {
        ctx.graph.nodes()[id]
            .location
            .as_ref()
            .is_some_and(|loc| Path::new(&loc.path).starts_with(c.dir()))
    }))
}

impl LaunchProvider for Android {
    fn filename(&self) -> &'static str {
        "AndroidManifest.xml"
    }

    fn discover(&self, c: Config<'_>, ctx: &Context<'_>) -> Result<Vec<Candidate>, String> {
        let doc = Document::parse_with_options(
            c.text,
            roxmltree::ParsingOptions {
                allow_dtd: false,
                nodes_limit: 100_000,
                ..Default::default()
            },
        )
        .map_err(|e| e.to_string())?;
        let root = doc.root_element();
        if !tag_is(root, "manifest") {
            return Ok(vec![]);
        }
        let ns = namespace(&c, root, ctx);
        let mut entries = Vec::new();
        for app in child_tag(root, "application") {
            let activities: Vec<_> = child_tag(app, "activity").collect();
            for component in app
                .children()
                .filter(|n| tag_is(*n, "activity") || tag_is(*n, "activity-alias"))
            {
                let Some(raw) = name_of(component) else {
                    continue;
                };
                // Both declarations must belong to the same filter and component.
                let Some((main, launcher)) =
                    child_tag(component, "intent-filter").find_map(|filter| {
                        let main =
                            child_tag(filter, "action").find(|n| name_of(*n) == Some(MAIN))?;
                        let launcher = child_tag(filter, "category")
                            .find(|n| name_of(*n) == Some(LAUNCHER))?;
                        Some((main, launcher))
                    })
                else {
                    continue;
                };
                let alias = tag_is(component, "activity-alias");
                let mut proof = vec![
                    evidence(
                        &c,
                        component,
                        if alias {
                            "activity-alias.android:name"
                        } else {
                            "activity.android:name"
                        },
                        raw,
                    ),
                    evidence(&c, main, "intent-filter.action", MAIN),
                    evidence(&c, launcher, "intent-filter.category", LAUNCHER),
                ];
                let mut target_raw = Some(raw);
                if alias {
                    target_raw = component.attribute((ANDROID, "targetActivity"));
                    if let Some(target) = target_raw {
                        proof.push(evidence(
                            &c,
                            component,
                            "activity-alias.android:targetActivity",
                            target,
                        ));
                    }
                }
                let absolute = target_raw.and_then(|name| expand(name, ns.as_ref()));
                if target_raw.is_some_and(|n| n.starts_with('.') || !n.contains('.'))
                    && let Some(ns) = &ns
                {
                    proof.push(ns.clone());
                }
                let target = absolute.as_deref().and_then(|name| {
                    if alias
                        && activities
                            .iter()
                            .filter(|n| {
                                name_of(**n)
                                    .and_then(|raw| expand(raw, ns.as_ref()))
                                    .as_deref()
                                    == Some(name)
                            })
                            .count()
                            != 1
                    {
                        return None;
                    }
                    class_target(&c, ctx, name)
                });
                entries.push(Candidate {
                    title: format!("Android · {raw} · {}", c.path.display()),
                    detail: if alias {
                        "Android launcher alias (source manifest, unmerged)".into()
                    } else {
                        "Android launcher activity (source manifest, unmerged)".into()
                    },
                    target,
                    evidence: proof,
                });
            }
        }
        Ok(entries)
    }
}
