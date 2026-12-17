//! Translate view-local node numbers to stable type/key identities before sending rows to the playground.

use std::collections::BTreeMap;

use proxima_core::keys::Key;
use proxima_core::node::{Id, NodeGlobalId};
use proxima_kinetic::View;
use proxima_planner::{Answer, Cell, Link};
use serde_json::{Value, json};

use crate::values;


pub fn properties(view: &View, node: NodeGlobalId) -> Value {
    Value::Object(
        view.properties(node)
            .expect("visible node")
            .map(|(name, value)| (name.to_owned(), values::json(value)))
            .collect(),
    )
}


fn identity(view: &View, node: NodeGlobalId) -> (String, String) {
    let t = view.node_type(node).expect("matched node is visible");
    let key = match view.key(node).expect("matched node has a key") {
        Key::Int(n) => n.to_string(),
        Key::Text(s) => s.to_owned(),
    };

    (format!("{}:{key}", t.index()), key)
}


fn edge(view: &View, link: Link) -> Value {
    json!({
        "type": view.base().link_types[link.link_type].name,
        "from": identity(view, link.from).0,
        "to": identity(view, link.to).0,
        "occurrence": link.occurrence,
    })
}


pub fn json(view: &View, answer: Answer, engine_us: u128) -> Value {
    let graph = answer.graph;
    let mut roles = BTreeMap::new();

    for link in &graph.links {
        roles.insert(link.from, "via");
        roles.insert(link.to, "via");
    }
    for end in graph.ends {
        roles.insert(end, "match");
    }
    for start in graph.starts {
        roles.insert(start, "start");
    }

    let nodes: BTreeMap<_, _> = roles
        .into_iter()
        .map(|(node, role)| {
            let t = view.node_type(node).expect("matched node is visible");
            let (id, key) = identity(view, node);
            (
                node,
                json!({"id": id, "type": view.base().node_types[t].name, "key": key, "role": role}),
            )
        })
        .collect();
    let links: Vec<_> = graph
        .links
        .into_iter()
        .map(|link| edge(view, link))
        .collect();
    let rows: Vec<Vec<Value>> = answer
        .rows
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|cell| match cell {
                    Cell::Node(node) => nodes[&node].clone(),
                    Cell::Link(link) => edge(view, link),
                    Cell::Scalar(value) => values::json(value),
                })
                .collect()
        })
        .collect();

    // Include properties once per drawn node, from this same view, even when many rows refer to it.
    let drawn: Vec<_> = nodes
        .into_iter()
        .map(|(id, mut node)| {
            node["properties"] = properties(view, id);
            node
        })
        .collect();

    let mut stats = json!({
        "rows": rows.len(),
        "total": answer.total,
        "engine_us": engine_us,
        "truncated": answer.truncated
    });
    if let Some(length) = graph.path_length {
        stats["path_length"] = length.into();
    }

    json!({
        "columns": answer.columns,
        "rows": rows,
        "graph": {"nodes": drawn, "links": links},
        "stats": stats,
    })
}
