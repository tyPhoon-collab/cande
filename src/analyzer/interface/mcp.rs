//! rmcp attribute and parameter evidence, without executing the server.
use super::{Node, Record, Site, SiteRole, children, literal, value, walk};
use std::path::Path;

fn attr<'a>(n: Node<'a>, src: &str) -> Option<Node<'a>> {
    let a = n.named_child(0)?;
    let name = a.named_child(0)?;
    matches!(value(name, src), "tool" | "rmcp::tool").then_some(a)
}
fn attr_field(a: Node<'_>, src: &str, k: &str) -> (bool, Option<String>) {
    let Some(tree) = children(a).into_iter().find(|n| n.kind() == "token_tree") else {
        return (false, None);
    };
    let list: Vec<_> = tree.children(&mut tree.walk()).collect();
    for (i, n) in list.iter().enumerate() {
        if value(*n, src) == k && list.get(i + 1).is_some_and(|x| value(*x, src) == "=") {
            return (true, list.get(i + 2).and_then(|x| literal(value(*x, src))));
        }
    }
    (false, None)
}
pub(super) fn collect(root: Node<'_>, src: &str, path: &Path) -> Vec<Record> {
    let mut f = Vec::new();
    let nodes = walk(root);
    let rmcp = nodes
        .iter()
        .any(|n| n.kind() == "use_declaration" && value(*n, src).contains("rmcp::"));
    if !rmcp {
        return f;
    }
    let structs: Vec<_> = nodes
        .iter()
        .copied()
        .filter(|n| {
            n.kind() == "struct_item" && n.parent().is_some_and(|p| p.kind() == "source_file")
        })
        .collect();
    for n in nodes
        .iter()
        .copied()
        .filter(|n| n.kind() == "function_item")
    {
        let mut prev = n.prev_named_sibling();
        let mut tool = None;
        while let Some(p) = prev {
            if p.kind() == "attribute_item" {
                if let Some(a) = attr(p, src) {
                    tool = Some((p, a));
                    break;
                }
            } else if !matches!(p.kind(), "line_comment" | "block_comment") {
                break;
            }
            prev = p.prev_named_sibling();
        }
        let Some((attribute, a)) = tool else {
            continue;
        };
        let Some(fn_name) = n
            .child_by_field_name("name")
            .map(|x| value(x, src).to_owned())
        else {
            continue;
        };
        let (explicit, name) = attr_field(a, src, "name");
        let unresolved = explicit && name.is_none();
        let name = name.unwrap_or_else(|| {
            if unresolved {
                format!("[unresolved name] {fn_name}")
            } else {
                fn_name
            }
        });
        let (_, description) = attr_field(a, src, "description");
        let input = n
            .child_by_field_name("parameters")
            .map(|p| value(p, src).to_owned());
        let output = n
            .child_by_field_name("return_type")
            .map(|p| value(p, src).to_owned());
        let mut sites = vec![
            Site::new(
                SiteRole::Handler,
                "Rust tool handler",
                n,
                path,
                "rmcp tool function",
            ),
            Site::new(
                SiteRole::Declare,
                "#[tool]",
                attribute,
                path,
                "Tool registration attribute",
            ),
        ];
        if let Some(type_name) = input
            .as_deref()
            .and_then(|s| s.split_once("Parameters<"))
            .and_then(|(_, r)| r.split_once('>').map(|(a, _)| a.trim()))
        {
            let found: Vec<_> = structs
                .iter()
                .copied()
                .filter(|s| {
                    s.child_by_field_name("name")
                        .is_some_and(|x| value(x, src) == type_name)
                })
                .collect();
            if let [s] = found.as_slice() {
                sites.push(Site::new(
                    SiteRole::Contract,
                    format!("Input {type_name}"),
                    *s,
                    path,
                    "Declared parameter struct (not generated JSON Schema)",
                ));
            }
        }
        f.push(Record {
            protocol: "MCP tools",
            endpoint: name.clone(),
            title: name,
            detail: description.unwrap_or_else(|| "rmcp tool declaration".into()),
            input,
            output,
            confidence: "Static rmcp attribute; live tools/list not verified".into(),
            sites,
        });
    }
    f
}
