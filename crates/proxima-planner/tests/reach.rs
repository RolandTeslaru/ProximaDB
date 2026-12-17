//! Exercise the real parser, checker and planner. Each node's primary key is its original position.

use std::collections::{BTreeMap, VecDeque};

use datafusion::arrow::array::Int64Array;
use proxima_core::graph::Graph;
use proxima_core::keys::{Key, PrimaryKeyMap};
use proxima_core::link::{LinkType, LinkTypeId};
use proxima_core::node::{Id, IndexVec, NodeLocalId, NodeType, NodeTypeId, NodeTypeMap};
use proxima_core::property::{PropertyColumn, PropertyKind};
use proxima_gql::{lexical_parser::parse, semantic_analyzer::typecheck};
use proxima_kinetic::{Edit, NodeKey, Store, Value, View};
use proxima_planner::{Answer, Cell, execute};


fn graph(n: usize, edges: &[(usize, usize)]) -> Store {
    let keys = Int64Array::from_iter_values(0..n as i64);
    let mut node_types = IndexVec::new();
    let t = node_types.push(NodeType {
        name: "Person".into(),
        primary_key_column: "id".into(),
        key: PropertyColumn::new("id", PropertyKind::Long, &keys).unwrap(),
        properties: vec![],
    });
    let pairs: Vec<_> = edges
        .iter()
        .map(|&(a, b)| (NodeLocalId::new(a), NodeLocalId::new(b)))
        .collect();
    let mut link_types = IndexVec::new();
    link_types.push(LinkType::build("F", t, t, n, n, &pairs));
    let node_type_mappings = NodeTypeMap::from_counts(&[n]);
    let pk_map = PrimaryKeyMap::build(&node_types, &node_type_mappings);

    Store::new(Graph {
        node_types,
        link_types,
        node_type_mappings,
        pk_map,
    })
}


async fn run(view: &View, text: &str) -> Answer {
    let tree = parse(text).unwrap();
    let query = typecheck(view.base(), &tree).unwrap();
    execute(view, &query, &BTreeMap::new()).await.unwrap()
}


fn count(answer: &Answer) -> usize {
    assert!(answer.graph.links.is_empty());
    let Cell::Scalar(Value::Long(n)) = answer.rows[0][0] else {
        panic!("expected a count")
    };
    n as usize
}


#[tokio::test]
async fn star_and_plus_differ_at_the_source_and_preserve_cycles() {
    let view = graph(4, &[(0, 1), (1, 2), (2, 0)]).view();
    let zero = run(
        &view,
        "MATCH ANY SHORTEST (a:Person {id:0})-[]->*(a) RETURN a",
    )
    .await;
    assert_eq!(zero.graph.path_length, Some(0));
    let cycle = run(
        &view,
        "MATCH ANY SHORTEST (a:Person {id:0})-[]->+(a) RETURN a",
    )
    .await;
    assert_eq!(cycle.graph.path_length, Some(3));
    assert_eq!(cycle.graph.links.len(), 3);

    for (quantifier, expected) in [("*", 3), ("+", 3), ("{1,2}", 2), ("{0,1}", 2)] {
        let q = format!("MATCH (a:Person {{id:0}})-[]->{quantifier}(b) RETURN count(DISTINCT b)");
        assert_eq!(count(&run(&view, &q).await), expected);
    }
    assert_eq!(
        count(
            &run(
                &view,
                "MATCH (a:Person {id:3})-[]-+(b) RETURN count(DISTINCT b)"
            )
            .await
        ),
        0
    );
}


#[tokio::test]
async fn parallel_links_keep_their_multiplicity_for_walks_but_only_one_shortest_witness() {
    let view = graph(3, &[(0, 1), (0, 1), (1, 2), (0, 2)]).view();
    let walks = run(
        &view,
        "MATCH (a:Person {id:0})-[]->{1,2}(b) RETURN count(b)",
    )
    .await;
    assert_eq!(count(&walks), 5);
    let both = run(
        &view,
        "MATCH ALL SHORTEST (a:Person {id:0})-[]->{1,2}(b) RETURN count(b)",
    )
    .await;
    assert_eq!(count(&both), 3);
    let one = run(
        &view,
        "MATCH ANY SHORTEST (a:Person {id:0})-[]->+(b:Person {id:2}) RETURN b",
    )
    .await;
    assert_eq!(one.graph.path_length, Some(1));
    assert_eq!(one.graph.links[0].to.index(), 2);

    let distinct = run(&view, "MATCH (a:Person {id:0})-[]->+(b) RETURN DISTINCT b").await;
    assert_eq!(distinct.total, 2);
    assert_eq!(distinct.graph.links.len(), 2);
    let exact = run(
        &view,
        "MATCH (a:Person {id:0})-[]->{2}(b) RETURN DISTINCT b",
    )
    .await;
    assert_eq!(exact.total, 1);
    assert_eq!(exact.graph.links.len(), 2);
}


#[tokio::test]
async fn unbounded_walks_pass_the_explicit_depth_limit_and_draw_only_the_page() {
    let edges: Vec<_> = (0..1500).map(|i| (i, i + 1)).collect();
    let view = graph(1502, &edges).view();
    let q = "MATCH (a:Person {id:0})-[]-*(b) WHERE a <> b RETURN count(DISTINCT b)";
    assert_eq!(count(&run(&view, q).await), 1500);
    let page = run(&view, "MATCH ANY SHORTEST (a:Person {id:0})-[]->*(b) WHERE b.id > 0 RETURN b ORDER BY b.id LIMIT 2").await;
    assert_eq!(page.total, 1500);
    assert_eq!(page.rows.len(), 2);
    assert_eq!(page.graph.links.len(), 2);
    assert!(page.truncated);
    let last = run(
        &view,
        "MATCH ANY SHORTEST (a:Person {id:0})-[]->*(b:Person {id:1500}) RETURN b",
    )
    .await;
    assert_eq!(last.graph.path_length, Some(1500));
}


#[tokio::test]
async fn edits_with_holes_use_visible_edges_and_preserve_old_and_rebuilt_views() {
    let store = graph(5, &[(0, 1), (1, 2), (0, 3), (3, 4)]);
    let before = store.view();
    let person = |id| NodeKey::new(NodeTypeId::ZERO, Key::Int(id));
    let add = |from, to| Edit::AddLink {
        link_type: LinkTypeId::ZERO,
        from: person(from),
        to: person(to),
    };
    let edited = store
        .apply(
            [(NodeTypeId::ZERO, 1)],
            vec![
                Edit::DeleteNode(person(1)),
                Edit::RemoveLink {
                    link_type: LinkTypeId::ZERO,
                    from: person(0),
                    to: person(3),
                },
                Edit::AddNode(person(5)),
                add(0, 5),
                add(2, 5),
            ],
        )
        .unwrap();

    let q = "MATCH ANY SHORTEST (a:Person {id:0})-[]-*(b:Person {id:2}) RETURN b";
    for view in [edited, store.rebuild().unwrap()] {
        let answer = run(&view, q).await;
        assert_eq!(answer.graph.path_length, Some(2));
        let links = &answer.graph.links;
        assert_eq!(view.key(links[0].to), Some(Key::Int(5)));
        assert_eq!(view.key(links[1].to), Some(Key::Int(5)));
        assert_eq!(view.key(links[1].from), Some(Key::Int(2)));
        let total = run(
            &view,
            "MATCH (a:Person {id:0})-[]-*(b) RETURN count(DISTINCT b)",
        )
        .await;
        assert_eq!(count(&total), 3);
    }
    let old = run(&before, q).await;
    assert_eq!(before.key(old.graph.links[0].to), Some(Key::Int(1)));
}


#[tokio::test]
async fn dense_frontiers_match_a_serial_queue_in_all_directions() {
    let n = 12_001;
    let mut edges = Vec::new();
    for i in 1..4001 {
        edges.extend([
            (0, i),
            (i, 4000 + i),
            (4000 + i, 8000 + i),
            (8000 + i, 0),
            (i, 0),
        ]);
    }
    let view = graph(n, &edges).view();
    for direction in ["-[]->", "<-[]-", "-[]-"] {
        let mut neighbors = vec![Vec::new(); n];
        for &(from, to) in &edges {
            if direction != "<-[]-" {
                neighbors[from].push(to);
            }
            if direction != "-[]->" {
                neighbors[to].push(from);
            }
        }
        let mut queue = VecDeque::from([0]);
        let mut distance = vec![usize::MAX; n];
        distance[0] = 0;
        while let Some(u) = queue.pop_front() {
            for &v in &neighbors[u] {
                if distance[v] == usize::MAX {
                    distance[v] = distance[u] + 1;
                    queue.push_back(v);
                }
            }
        }
        for depth in 1..=4 {
            let text = format!(
                "MATCH ANY SHORTEST (a:Person {{id:0}}){direction}{{0,{depth}}}(b) RETURN count(b)"
            );
            assert_eq!(
                count(&run(&view, &text).await),
                distance.iter().filter(|&&d| d <= depth).count()
            );
        }
        let text = format!(
            "MATCH ANY SHORTEST (a:Person {{id:0}}){direction}*(b:Person {{id:7000}}) RETURN b"
        );
        let answer = run(&view, &text).await;
        assert_eq!(answer.graph.path_length, Some(distance[7000]));
        for link in answer.graph.links {
            assert!(edges.contains(&(link.from.index(), link.to.index())));
        }
    }
}
