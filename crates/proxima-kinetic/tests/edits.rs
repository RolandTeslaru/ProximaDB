//! Exercise the same reads against the edit layer, a repacked graph and a reloaded snapshot.

use std::sync::Arc;

use arrow_array::{
    Array, BooleanArray, Date32Array, Float64Array, Int32Array, Int64Array, StringArray,
    TimestampMicrosecondArray,
};
use proxima_core::graph::Graph;
use proxima_core::keys::{Key, PrimaryKeyMap};
use proxima_core::link::{Direction, LinkType, LinkTypeId};
use proxima_core::node::{
    Id, IndexVec, NodeGlobalId, NodeLocalId, NodeType, NodeTypeId, NodeTypeMap,
};
use proxima_core::property::{PropertyColumn, PropertyKind};
use proxima_kinetic::{Edit, EditError, NodeKey, Store, Value, View};
use proxima_load::snapshot;

const USER: NodeTypeId = NodeTypeId::ZERO;
const FOLLOWS: LinkTypeId = LinkTypeId::ZERO;
const LARGE: i64 = 9_007_199_254_740_993;


fn user(n: i64) -> NodeKey {
    NodeKey::new(USER, Key::Int(n))
}


fn device(name: &str) -> NodeKey {
    NodeKey::new(USER.next(), Key::Text(name))
}


fn graph() -> Graph {
    let column = |name, kind, array: &dyn Array| PropertyColumn::new(name, kind, array).unwrap();
    let mut node_types = IndexVec::new();

    node_types.push(NodeType {
        name: "User".into(),
        primary_key_column: "id".into(),
        key: column("id", PropertyKind::Long, &Int64Array::from(vec![1, 2, 3])),
        properties: vec![
            column(
                "status",
                PropertyKind::String,
                &StringArray::from(vec!["on"; 3]),
            ),
            column("age", PropertyKind::Integer, &Int32Array::from(vec![10; 3])),
            column("count", PropertyKind::Long, &Int64Array::from(vec![0; 3])),
            column(
                "price",
                PropertyKind::Double,
                &Float64Array::from(vec![0.0; 3]),
            ),
            column(
                "active",
                PropertyKind::Boolean,
                &BooleanArray::from(vec![false; 3]),
            ),
            column("day", PropertyKind::Date, &Date32Array::from(vec![0; 3])),
            column(
                "time",
                PropertyKind::Timestamp,
                &TimestampMicrosecondArray::from(vec![0; 3]),
            ),
        ],
    });
    let devices = node_types.push(NodeType {
        name: "Device".into(),
        primary_key_column: "key".into(),
        key: column(
            "key",
            PropertyKind::String,
            &StringArray::from(vec!["phone"]),
        ),
        properties: vec![],
    });

    let mut link_types = IndexVec::new();
    let a = NodeLocalId::ZERO;
    let b = a.next();
    link_types.push(LinkType::build(
        "FOLLOWS",
        USER,
        USER,
        3,
        3,
        &[(a, b), (a, b), (b, b)],
    ));
    link_types.push(LinkType::build("USES", USER, devices, 3, 1, &[(b, a)]));

    let node_type_mappings = NodeTypeMap::from_counts(&[3, 1]);
    let pk_map = PrimaryKeyMap::build(&node_types, &node_type_mappings);
    Graph {
        node_types,
        node_type_mappings,
        link_types,
        pk_map,
    }
}


fn id(view: &View, n: i64) -> NodeGlobalId {
    view.find(USER, Key::Int(n)).unwrap()
}


fn set(n: i64, property: &str, value: Value) -> Edit {
    Edit::SetProperty {
        node: user(n),
        property: property.into(),
        value,
    }
}


#[test]
fn rejects_the_whole_action_and_allows_retrying_its_sequence() {
    let store = Store::new(graph());
    let original = store.view();

    let invalid = [
        Edit::AddNode(user(2)),
        Edit::AddNode(NodeKey::new(USER, Key::Text("4"))),
        Edit::DeleteNode(user(99)),
        set(2, "age", Value::Long(22)),
        set(2, "unknown", Value::Null),
        Edit::AddLink {
            link_type: FOLLOWS,
            from: user(1),
            to: device("phone"),
        },
    ];
    for bad in invalid {
        let edits = vec![Edit::AddNode(user(4)), Edit::DeleteNode(user(1)), bad];
        assert!(store.apply([(USER, 7)], edits).is_err());
        assert!(Arc::ptr_eq(&original, &store.view()));
    }

    let view = store
        .apply([(USER, 7)], vec![Edit::AddNode(user(4))])
        .unwrap();
    assert_eq!(view.sequence(USER), 7);
    assert_eq!(view.node_count(), 5);
    assert!(matches!(
        store.apply([(USER, 7)], vec![]),
        Err(EditError::Stale { .. })
    ));
    assert!(matches!(
        store.apply([(USER, 3)], vec![]),
        Err(EditError::Stale { .. })
    ));
    assert_eq!(
        store
            .apply([(USER, u64::MAX)], vec![])
            .unwrap()
            .sequence(USER),
        u64::MAX
    );
}


#[test]
fn arrow_values_round_trip_without_losing_integer_precision_or_nulls() {
    let store = Store::new(graph());
    let before = store.view();
    let values = [
        ("status", Value::Str("new".into())),
        ("age", Value::Integer(-17)),
        ("count", Value::Long(LARGE)),
        ("price", Value::Num(7.25)),
        ("active", Value::Bool(true)),
        ("day", Value::Date(-5)),
        ("time", Value::Timestamp(LARGE)),
    ];

    let mut edits = vec![
        Edit::AddNode(user(LARGE)),
        Edit::AddNode(device("tablet")),
        set(1, "status", Value::Str(String::new())),
        set(2, "age", Value::Null),
        set(3, "count", Value::Long(1)),
        set(3, "count", Value::Long(2)),
        Edit::AddLink {
            link_type: FOLLOWS.next(),
            from: user(LARGE),
            to: device("tablet"),
        },
    ];
    edits.extend(
        values
            .iter()
            .map(|(name, value)| set(LARGE, name, value.clone())),
    );
    let edited = store.apply([(USER, 91), (USER.next(), 4)], edits).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let at = dir.path().join("live.proxima");
    snapshot::write(&edited.pack().unwrap(), &at).unwrap();
    let restored =
        Store::starting_at(snapshot::read(&at).unwrap(), edited.sequences().clone()).unwrap();

    for view in [edited, store.rebuild().unwrap(), restored.view()] {
        assert_eq!(view.sequence(USER), 91);
        assert_eq!(view.sequence(USER.next()), 4);
        let added = id(&view, LARGE);
        assert_eq!(view.key(added), Some(Key::Int(LARGE)));
        for (name, value) in &values {
            assert_eq!(view.property(added, name).as_ref(), Some(value));
        }

        assert_eq!(
            view.property(id(&view, 1), "status"),
            Some(Value::Str(String::new()))
        );
        assert_eq!(view.property(id(&view, 2), "age"), Some(Value::Null));
        assert_eq!(view.property(id(&view, 3), "count"), Some(Value::Long(2)));
        let tablet = view.find(USER.next(), Key::Text("tablet")).unwrap();
        assert_eq!(
            view.neighbors(tablet, FOLLOWS.next(), Direction::Backward)
                .collect::<Vec<_>>(),
            [added]
        );
        assert_eq!(view.link_count(), 5);
    }

    assert_eq!(
        before.property(id(&before, 1), "status"),
        Some(Value::Str("on".into()))
    );
    assert!(before.find(USER, Key::Int(LARGE)).is_none());
}


#[test]
fn parallel_links_self_loops_deletes_and_key_reuse_are_isolated_by_view() {
    let store = Store::new(graph());
    let old = store.view();
    let remove = Edit::RemoveLink {
        link_type: FOLLOWS,
        from: user(1),
        to: user(2),
    };
    let one = store.apply([(USER, 1)], vec![remove.clone()]).unwrap();
    let none = store
        .apply([(USER, 2)], vec![remove.clone(), remove])
        .unwrap();

    let replaced = store
        .apply(
            [(USER, 3)],
            vec![
                Edit::DeleteNode(user(2)),
                Edit::AddNode(user(2)),
                Edit::AddLink {
                    link_type: FOLLOWS,
                    from: user(1),
                    to: user(2),
                },
                Edit::AddLink {
                    link_type: FOLLOWS,
                    from: user(1),
                    to: user(2),
                },
                Edit::RemoveLink {
                    link_type: FOLLOWS,
                    from: user(1),
                    to: user(2),
                },
            ],
        )
        .unwrap();

    assert_ne!(id(&old, 2), id(&replaced, 2));
    assert_eq!(replaced.key(id(&old, 2)), None);
    assert_eq!(
        replaced
            .neighbors(id(&old, 2), FOLLOWS, Direction::Both)
            .count(),
        0
    );

    for view in [replaced, store.rebuild().unwrap()] {
        let b = id(&view, 2);
        assert_eq!(view.property(b, "age"), Some(Value::Null));
        assert_eq!(view.node_count(), 4);
        assert_eq!(view.link_count(), 1);
        assert_eq!(
            view.neighbors(b, FOLLOWS, Direction::Backward)
                .collect::<Vec<_>>(),
            [id(&view, 1)]
        );
        assert_eq!(
            view.neighbors(b, FOLLOWS.next(), Direction::Forward)
                .count(),
            0
        );
    }

    for (view, n) in [(old, 2), (one, 1), (none, 0)] {
        assert_eq!(
            view.neighbors(id(&view, 1), FOLLOWS, Direction::Forward)
                .count(),
            n
        );
        assert_eq!(
            view.neighbors(id(&view, 2), FOLLOWS, Direction::Backward)
                .count(),
            n + 1
        );
        assert_eq!(view.link_count(), n + 2);
    }
}


#[test]
fn every_reader_sees_a_whole_action_while_writing_and_rebuilding() {
    let store = Store::new(graph());
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            for seq in 1..=200 {
                store
                    .apply(
                        [(USER, seq)],
                        vec![
                            set(1, "count", Value::Long(seq as i64)),
                            set(2, "count", Value::Long(seq as i64)),
                        ],
                    )
                    .unwrap();
            }
        });

        for _ in 0..10 {
            store.rebuild().unwrap();
            let view = store.view();
            for n in [1, 2] {
                assert_eq!(
                    view.property(id(&view, n), "count"),
                    Some(Value::Long(view.sequence(USER) as i64))
                );
            }
        }
        writer.join().unwrap();
    });
    assert_eq!(store.view().sequence(USER), 200);
}


#[test]
fn rebuild_replays_actions_by_key_when_node_numbers_change() {
    let store = Store::new(graph());
    let start = store
        .apply([(USER, 1)], vec![Edit::DeleteNode(user(1))])
        .unwrap();
    let rebuild = store.begin_rebuild().unwrap();
    assert!(matches!(
        store.rebuild(),
        Err(proxima_kinetic::RebuildError::InProgress)
    ));

    let in_flight = store
        .apply(
            [(USER, 2)],
            vec![
                Edit::AddNode(user(4)),
                Edit::AddLink {
                    link_type: FOLLOWS,
                    from: user(2),
                    to: user(4),
                },
                set(2, "count", Value::Long(LARGE)),
            ],
        )
        .unwrap();
    assert!(
        store
            .apply([(USER, 3)], vec![Edit::AddNode(user(4))])
            .is_err()
    );
    store
        .apply([(USER, 3)], vec![Edit::DeleteNode(user(3))])
        .unwrap();

    let published = rebuild.finish().unwrap();
    assert_ne!(id(&start, 2), id(&published, 2));
    assert_eq!(published.sequence(USER), 3);
    assert_eq!(
        published.property(id(&published, 2), "count"),
        Some(Value::Long(LARGE))
    );
    assert_eq!(
        published
            .neighbors(id(&published, 4), FOLLOWS, Direction::Backward)
            .collect::<Vec<_>>(),
        [id(&published, 2)]
    );
    assert!(published.find(USER, Key::Int(3)).is_none());
    assert!(in_flight.find(USER, Key::Int(3)).is_some());
    assert!(start.find(USER, Key::Int(4)).is_none());

    let cancelled = store.begin_rebuild().unwrap();
    store
        .apply([(USER, 4)], vec![Edit::DeleteNode(user(4))])
        .unwrap();
    drop(cancelled);
    let retry = store.rebuild().unwrap();
    assert_eq!(retry.sequence(USER), 4);
    assert_eq!(retry.base().node_count(), retry.node_count());
    assert!(retry.find(USER, Key::Int(4)).is_none());
}


#[test]
fn empty_node_types_can_be_repopulated() {
    let store = Store::new(graph());
    store
        .apply(
            [(USER, 1)],
            (1..=3).map(|n| Edit::DeleteNode(user(n))).collect(),
        )
        .unwrap();
    let empty = store.rebuild().unwrap();
    assert_eq!(empty.link_count(), 0);
    assert_eq!(empty.nodes(USER).count(), 0);

    store
        .apply(
            [(USER, 2)],
            vec![
                Edit::AddNode(user(1)),
                set(1, "status", Value::Str("back".into())),
            ],
        )
        .unwrap();
    let again = store.rebuild().unwrap();
    assert_eq!(
        again.property(id(&again, 1), "status"),
        Some(Value::Str("back".into()))
    );
    assert_eq!(again.property(id(&again, 1), "age"), Some(Value::Null));
}


#[test]
fn scans_share_unchanged_columns_and_follow_visible_node_order() {
    let store = Store::new(graph());
    let first = store
        .apply([(USER, 1)], vec![set(2, "count", Value::Long(LARGE))])
        .unwrap();
    let age = first.property_column(USER, "age").unwrap().unwrap();
    let base = first.base().property_column(USER, "age").unwrap();

    assert!(Arc::ptr_eq(&age.values, &base.values));
    assert_eq!(
        first
            .property_column(USER, "count")
            .unwrap()
            .unwrap()
            .value_at(NodeLocalId::new(1)),
        Value::Long(LARGE)
    );

    let replaced = store
        .apply(
            [(USER, 2)],
            vec![
                Edit::DeleteNode(user(2)),
                Edit::AddNode(user(4)),
                set(4, "status", Value::Str("offline".into())),
            ],
        )
        .unwrap();
    let removed = store
        .apply([(USER, 3)], vec![Edit::DeleteNode(user(4))])
        .unwrap();

    for view in [replaced, removed, store.rebuild().unwrap()] {
        for name in ["age", "count", "status"] {
            let column = view.property_column(USER, name).unwrap().unwrap();
            assert_eq!(column.values.len(), view.nodes(USER).count());
            for (row, node) in view.nodes(USER).enumerate() {
                assert_eq!(
                    Some(column.value_at(NodeLocalId::new(row))),
                    view.property(node, name)
                );
            }
        }
    }
}


/// A plain list of edges is the reference for both directions, including duplicate edges and loops.
#[test]
fn mixed_link_edits_match_a_list_across_rebuilds() {
    let store = Store::new(graph());
    let mut edges = vec![(1, 2), (1, 2), (2, 2)];
    let mut seed = 41_u64;
    let mut next = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        seed >> 32
    };

    for sequence in 1..=500 {
        let from = (next() % 3 + 1) as i64;
        let to = (next() % 3 + 1) as i64;
        let edits = match next() % 10 {
            0 => {
                edges.retain(|&(a, b)| a != from && b != from);
                vec![Edit::DeleteNode(user(from)), Edit::AddNode(user(from))]
            }
            1..=4 => {
                if let Some(i) = edges.iter().position(|&pair| pair == (from, to)) {
                    edges.remove(i);
                }
                vec![Edit::RemoveLink {
                    link_type: FOLLOWS,
                    from: user(from),
                    to: user(to),
                }]
            }
            _ => {
                edges.push((from, to));
                vec![Edit::AddLink {
                    link_type: FOLLOWS,
                    from: user(from),
                    to: user(to),
                }]
            }
        };

        store.apply([(USER, sequence)], edits).unwrap();
        if sequence % 17 == 0 {
            store.rebuild().unwrap();
        }

        let view = store.view();
        for n in 1..=3 {
            for direction in [Direction::Forward, Direction::Backward] {
                let mut expected: Vec<_> = edges
                    .iter()
                    .filter_map(|&(a, b)| {
                        let (source, target) = if direction == Direction::Forward {
                            (a, b)
                        } else {
                            (b, a)
                        };
                        (source == n).then(|| id(&view, target))
                    })
                    .collect();
                let mut actual: Vec<_> = view.neighbors(id(&view, n), FOLLOWS, direction).collect();

                expected.sort();
                actual.sort();
                assert_eq!(
                    actual, expected,
                    "sequence {sequence}, node {n}, {direction:?}"
                );
            }
        }
    }
}


#[test]
fn cross_type_links_advance_only_the_source_even_during_replay() {
    let store = Store::new(graph());
    let devices = USER.next();
    let uses = FOLLOWS.next();
    let start = store
        .apply([(USER, 100)], vec![set(1, "age", Value::Integer(20))])
        .unwrap();
    let rebuild = store.begin_rebuild().unwrap();

    // A lower sequence from another stream must be accepted and replayed before the link referring to it.
    let tablet = device("tablet");
    let added = store
        .apply([(devices, 1)], vec![Edit::AddNode(tablet.clone())])
        .unwrap();
    let link = Edit::AddLink {
        link_type: uses,
        from: user(1),
        to: tablet.clone(),
    };
    assert!(matches!(
        store.apply([(USER, 101), (devices, 2)], vec![link.clone()]),
        Err(EditError::UnusedSequence(t)) if t == devices
    ));
    store.apply([(USER, 101)], vec![link]).unwrap();

    let linked = rebuild.finish().unwrap();
    assert_eq!(start.sequence(devices), 0);
    assert_eq!(added.sequence(USER), 100);
    assert_eq!(linked.sequence(USER), 101);
    assert_eq!(linked.sequence(devices), 1);
    let target = linked.find(devices, tablet.key()).unwrap();
    assert_eq!(
        linked
            .neighbors(target, uses, Direction::Backward)
            .collect::<Vec<_>>(),
        [id(&linked, 1)]
    );

    let remove = Edit::RemoveLink {
        link_type: uses,
        from: user(1),
        to: tablet,
    };
    let removed = store.apply([(USER, 102)], vec![remove]).unwrap();
    assert_eq!(removed.sequence(USER), 102);
    assert_eq!(removed.sequence(devices), 1);
    assert_eq!(
        removed.neighbors(target, uses, Direction::Backward).count(),
        0
    );
}


#[test]
fn multi_type_actions_publish_all_sequences_or_none() {
    let store = Store::new(graph());
    let devices = USER.next();
    let before = store.apply([(devices, 7)], vec![]).unwrap();
    let edits = vec![Edit::AddNode(user(4)), Edit::AddNode(device("tablet"))];

    assert!(matches!(
        store.apply([(USER, 7)], edits.clone()),
        Err(EditError::MissingSequence(t)) if t == devices
    ));
    assert!(matches!(
        store.apply([(USER, 7), (devices, 7)], edits.clone()),
        Err(EditError::Stale { node_type, published: 7, .. }) if node_type == devices
    ));
    assert!(matches!(
        store.apply([(USER, 7), (devices, 8)], vec![Edit::AddNode(user(4)), Edit::AddNode(device(""))]),
        Err(EditError::InvalidKey(t)) if t == devices
    ));
    assert!(Arc::ptr_eq(&before, &store.view()));

    let after = store.apply([(USER, 7), (devices, 8)], edits).unwrap();
    assert_eq!(after.sequence(USER), 7);
    assert_eq!(after.sequence(devices), 8);
    assert_eq!(after.node_count(), before.node_count() + 2);
    assert_eq!(before.sequence(USER), 0);
    assert_eq!(before.sequence(devices), 7);
}


#[test]
fn sequence_inputs_are_checked_before_publication() {
    let store = Store::new(graph());
    let invalid = USER.next().next();
    assert!(matches!(
        store.apply([], vec![]),
        Err(EditError::EmptySequences)
    ));
    assert!(
        matches!(store.apply([(invalid, 1)], vec![]), Err(EditError::UnknownNodeType(t)) if t == invalid)
    );
    assert!(matches!(
        store.apply([(USER, 1), (USER, 2)], vec![]),
        Err(EditError::DuplicateSequence(USER))
    ));
    assert_eq!(store.view().sequence(USER), 0);
    assert!(matches!(
        Store::starting_at(graph(), IndexVec::filled(1, 0)),
        Err(EditError::SequenceCount { .. })
    ));
}
