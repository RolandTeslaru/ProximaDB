//! The type checker: one test per rule (`Code`), and the narrowing of node and link types.
//!
//! The graph:
//!
//! | node type | properties |
//! |---|---|
//! | User | nodeId (key), status: string, age: long |
//! | Device | nodeId (key), model: string, serial: long |
//! | Company | nodeId (key), name: string, serial: string |
//!
//! | link type | from | to |
//! |---|---|---|
//! | FOLLOWS | User | User |
//! | USES | User | Device |
//! | WORKS_AT | User | Company |

use std::sync::Arc;

use arrow_array::{ArrayRef, Int64Array, StringArray};
use proxima_core::graph::Graph;
use proxima_core::keys::PrimaryKeyMap;
use proxima_core::link::{Direction, LinkType};
use proxima_core::node::{Id, IndexVec, NodeLocalId, NodeType, NodeTypeId, NodeTypeMap};
use proxima_core::property::{PropertyColumn, PropertyKind};
use proxima_gql::lexical_parser::parse;
use proxima_gql::semantic_analyzer::*;


fn text(values: &[&str]) -> ArrayRef {
    Arc::new(StringArray::from(values.to_vec()))
}


fn long(values: &[i64]) -> ArrayRef {
    Arc::new(Int64Array::from(values.to_vec()))
}


fn column(name: &str, kind: PropertyKind, values: ArrayRef) -> PropertyColumn {
    PropertyColumn::new(name, kind, values.as_ref()).unwrap()
}


fn node_type(name: &str, keys: &[&str], properties: Vec<PropertyColumn>) -> NodeType {
    NodeType {
        name: name.to_string(),
        primary_key_column: "nodeId".to_string(),
        key: column("nodeId", PropertyKind::String, text(keys)),
        properties,
    }
}


fn graph() -> Graph {
    let node_types: IndexVec<NodeTypeId, NodeType> = [
        node_type(
            "User",
            &["ana", "ben"],
            vec![
                column("status", PropertyKind::String, text(&["active", "banned"])),
                column("age", PropertyKind::Long, long(&[25, 34])),
            ],
        ),
        node_type(
            "Device",
            &["d1"],
            vec![
                column("model", PropertyKind::String, text(&["phone"])),
                column("serial", PropertyKind::Long, long(&[7])),
            ],
        ),
        node_type(
            "Company",
            &["c1"],
            vec![
                column("name", PropertyKind::String, text(&["acme"])),
                column("serial", PropertyKind::String, text(&["X-1"])),
            ],
        ),
    ]
    .into_iter()
    .collect();

    let (user, device, company) = (NodeTypeId::new(0), NodeTypeId::new(1), NodeTypeId::new(2));
    let first = (NodeLocalId::new(0), NodeLocalId::new(0));

    let link_types = [
        LinkType::build("FOLLOWS", user, user, 2, 2, &[first]),
        LinkType::build("USES", user, device, 2, 1, &[first]),
        LinkType::build("WORKS_AT", user, company, 2, 1, &[first]),
    ]
    .into_iter()
    .collect();

    let node_type_mappings = NodeTypeMap::from_counts(&[2, 1, 1]);
    let pk_map = PrimaryKeyMap::build(&node_types, &node_type_mappings);

    Graph {
        node_types,
        node_type_mappings,
        link_types,
        pk_map,
    }
}


fn check(query: &str) -> CheckedQuery {
    let parsed = parse(query).unwrap_or_else(|e| panic!("{query}: {e}"));

    typecheck(&graph(), &parsed).unwrap_or_else(|e| panic!("{query}: {e:?}"))
}


/// The rule broken, and the text the error points at (empty when it has no position).
fn mistake(query: &str) -> (Code, &str) {
    let parsed = parse(query).unwrap_or_else(|e| panic!("{query}: {e}"));
    let error = typecheck(&graph(), &parsed).expect_err(query);
    let at = error.at.map_or("", |at| &query[at]);

    (error.code, at)
}


/// The node types the variable `name` can be, by name.
fn types(q: &CheckedQuery, name: &str) -> Vec<String> {
    let graph = graph();
    let v = q
        .variables
        .iter()
        .find(|v| v.name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("no variable {name}"));

    v.bound
        .node_types()
        .expect("a node variable")
        .iter()
        .map(|&t| graph.node_types[t].name.clone())
        .collect()
}


/// The link types hop `h` of the first path can walk, by name.
fn link_types(q: &CheckedQuery, h: usize) -> Vec<String> {
    let graph = graph();

    q.paths[0].hops[h]
        .link_types
        .iter()
        .map(|&l| graph.link_types[l].name.clone())
        .collect()
}


// ---------------------------------------------------------------- names


#[test]
fn a_label_is_its_node_type() {
    let q = check("MATCH (a:User) RETURN a");

    assert_eq!(types(&q, "a"), ["User"]);
}


#[test]
fn an_unknown_node_type_points_at_its_name() {
    assert_eq!(
        mistake("MATCH (a:Usr) RETURN a"),
        (Code::UnknownNodeType, "Usr")
    );
}


#[test]
fn an_unknown_link_type_points_at_its_name() {
    assert_eq!(
        mistake("MATCH (a:User)-[:FOLLOW]->(b) RETURN b"),
        (Code::UnknownLinkType, "FOLLOW")
    );
}


#[test]
fn a_variable_no_pattern_binds_points_at_its_name() {
    assert_eq!(
        mistake("MATCH (a:User) RETURN c"),
        (Code::UnknownVariable, "c")
    );
}


#[test]
fn a_variable_written_twice_is_one_node() {
    let q = check("MATCH (a:User)-[:FOLLOWS]->(b)-[:FOLLOWS]->(a) RETURN b");

    assert_eq!(q.variables.len(), 2);
    assert_eq!(q.paths[0].hops[1].to, q.paths[0].start);
}


#[test]
fn a_variable_is_shared_by_every_match() {
    let q = check("MATCH (a:User) MATCH (a)-[:USES]->(d) RETURN d");

    assert_eq!(q.variables.len(), 2);
    assert_eq!(types(&q, "d"), ["Device"]);
}


#[test]
fn a_name_cant_be_a_node_and_a_link() {
    assert_eq!(
        mistake("MATCH (a:User)-[a:FOLLOWS]->(b) RETURN b"),
        (Code::NodeAndLink, "a")
    );
}


#[test]
fn a_link_variable_is_written_once() {
    assert_eq!(
        mistake("MATCH (a:User)-[r:FOLLOWS]->(b)-[r:FOLLOWS]->(c) RETURN c"),
        (Code::LinkVariableReused, "r")
    );
}


// ---------------------------------------------------------------- labels


#[test]
fn a_node_without_labels_or_links_can_be_any_type() {
    let q = check("MATCH (x) RETURN x");

    assert_eq!(types(&q, "x"), ["User", "Device", "Company"]);
}


#[test]
fn label_expressions_choose_types() {
    assert_eq!(
        types(&check("MATCH (x:Device|Company) RETURN x"), "x"),
        ["Device", "Company"]
    );
    assert_eq!(
        types(&check("MATCH (x:!User) RETURN x"), "x"),
        ["Device", "Company"]
    );
    assert_eq!(
        types(&check("MATCH (x:%) RETURN x"), "x"),
        ["User", "Device", "Company"]
    );
}


#[test]
fn a_variable_cant_be_two_types() {
    assert_eq!(
        mistake("MATCH (a:User), (a:Device) RETURN a").0,
        Code::NoNodeType
    );
}


#[test]
fn a_node_no_type_can_be_is_a_mistake() {
    assert_eq!(
        mistake("MATCH (x:User&Device) RETURN x"),
        (Code::NoNodeType, "(x:User&Device)")
    );
}


// ---------------------------------------------------------------- narrowing


#[test]
fn a_node_without_a_label_takes_its_type_from_the_link() {
    let q = check("MATCH (a:User)-[:USES]->(d) RETURN d");

    assert_eq!(types(&q, "d"), ["Device"]);
    assert_eq!(q.paths[0].hops[0].direction, Direction::Forward);
}


#[test]
fn a_link_walked_backward_reads_its_ends_the_other_way() {
    let q = check("MATCH (d:Device)<-[:USES]-(a) RETURN a");

    assert_eq!(types(&q, "a"), ["User"]);
    assert_eq!(q.paths[0].hops[0].direction, Direction::Backward);
}


#[test]
fn a_link_without_a_type_is_every_link_type_that_fits() {
    let q = check("MATCH (a:User)-[]->(c:Company) RETURN c");

    assert_eq!(link_types(&q, 0), ["WORKS_AT"]);
}


#[test]
fn a_link_that_cant_start_at_its_node_is_a_mistake() {
    assert_eq!(
        mistake("MATCH (d:Device)-[:USES]->(a) RETURN a"),
        (Code::NoLinkType, "-[:USES]->")
    );
}


#[test]
fn narrowing_reaches_back_across_hops() {
    // USES starts at User, so y is a User; the only link type into a User is FOLLOWS, so x is a User too.
    let q = check("MATCH (x)-[]->(y)-[:USES]->(d) RETURN x");

    assert_eq!(types(&q, "y"), ["User"]);
    assert_eq!(types(&q, "x"), ["User"]);
    assert_eq!(link_types(&q, 0), ["FOLLOWS"]);
}


// ---------------------------------------------------------------- repeats


#[test]
fn a_repeat_keeps_its_bounds() {
    let q = check("MATCH (a:User)-[:FOLLOWS]->{1,3}(b)-[:USES]->(d) RETURN b");

    assert_eq!(
        (q.paths[0].hops[0].min, q.paths[0].hops[0].max),
        (1, Some(3))
    );
    assert_eq!(
        (q.paths[0].hops[1].min, q.paths[0].hops[1].max),
        (1, Some(1))
    );
}


#[test]
fn a_repeat_needs_bounds_that_make_sense() {
    for query in [
        "MATCH (a:User)-[:FOLLOWS]->{1,}(b) RETURN b",
        "MATCH (a:User)-[:FOLLOWS]->{0}(b) RETURN b",
        "MATCH (a:User)-[:FOLLOWS]->{1,5000}(b) RETURN b",
    ] {
        assert_eq!(mistake(query).0, Code::BadRepeat, "{query}");
    }
}


#[test]
fn a_repeat_of_a_link_that_changes_type_is_a_mistake() {
    // USES goes from User to Device, and no USES starts at a Device.
    assert_eq!(
        mistake("MATCH (a:User)-[:USES]->{2}(d) RETURN d").0,
        Code::NoLinkType
    );
}


#[test]
fn a_repeat_from_zero_can_end_where_it_started() {
    // Zero links: x is a itself, a User. One link: a Device.
    let q = check("MATCH (a:User)-[:USES]->{0,1}(x) RETURN x");

    assert_eq!(types(&q, "x"), ["User", "Device"]);
}


#[test]
fn a_named_link_cant_repeat() {
    assert_eq!(
        mistake("MATCH (a:User)-[r:FOLLOWS]->{1,3}(b) RETURN b"),
        (Code::NotSupported, "r")
    );
}


// ---------------------------------------------------------------- properties and conditions


#[test]
fn a_where_on_a_property_is_a_boolean_filter() {
    let q = check("MATCH (a:User) WHERE a.age > 30 RETURN a");

    assert_eq!(q.filters.len(), 1);
    assert_eq!(q.filters[0].ty, ValueType::Scalar(PropertyKind::Boolean));
}


#[test]
fn a_property_map_is_an_equality_filter() {
    let q = check("MATCH (a:User {status: 'active', nodeId: 'ana'}) RETURN a");

    assert_eq!(q.filters.len(), 2);
    assert!(matches!(
        q.filters[0].expr,
        CheckedExpr::Compare(_, proxima_gql::lexical_parser::ast::Comparison::Equal, _)
    ));
}


#[test]
fn an_unknown_property_points_at_it() {
    assert_eq!(
        mistake("MATCH (a:User) WHERE a.agee > 30 RETURN a"),
        (Code::UnknownProperty, "a.agee")
    );
}


#[test]
fn a_property_one_of_the_types_has_is_enough() {
    check("MATCH (x:User|Device) WHERE x.model = 'phone' RETURN x");
}


#[test]
fn a_property_with_two_kinds_is_a_mistake() {
    // serial is a long on Device and a string on Company.
    assert_eq!(
        mistake("MATCH (x:Device|Company) WHERE x.serial = 7 RETURN x"),
        (Code::WrongType, "x.serial")
    );
}


#[test]
fn comparing_text_with_a_number_is_a_mistake() {
    assert_eq!(
        mistake("MATCH (a:User) WHERE a.status > 3 RETURN a").0,
        Code::WrongType
    );
    assert_eq!(
        mistake("MATCH (a:User {age: 'old'}) RETURN a"),
        (Code::WrongType, "age")
    );
}


#[test]
fn numbers_of_different_kinds_compare() {
    check("MATCH (a:User) WHERE a.age > 30.5 RETURN a");
}


#[test]
fn a_where_must_be_a_boolean() {
    assert_eq!(
        mistake("MATCH (a:User) WHERE a.age RETURN a"),
        (Code::WrongType, "a.age")
    );
    assert_eq!(
        mistake("MATCH (a:User) WHERE NOT a.status RETURN a").0,
        Code::WrongType
    );
}


#[test]
fn parameters_and_null_compare_with_anything() {
    check("MATCH (a:User) WHERE a.age > $min AND a.status <> NULL RETURN a");
}


#[test]
fn a_date_that_cant_exist_is_a_mistake() {
    assert_eq!(
        mistake("MATCH (a:User) WHERE DATE '2024-13-01' IS NULL RETURN a"),
        (Code::WrongType, "")
    );
}


#[test]
fn links_have_no_properties() {
    assert_eq!(
        mistake("MATCH (a:User)-[r:FOLLOWS]->(b) WHERE r.since > 1 RETURN b"),
        (Code::LinkProperty, "r.since")
    );
    assert_eq!(
        mistake("MATCH (a:User)-[:FOLLOWS {since: 1}]->(b) RETURN b"),
        (Code::LinkProperty, "since")
    );
}


// ---------------------------------------------------------------- RETURN and ORDER BY


#[test]
fn return_columns_are_named_and_typed() {
    let q = check("MATCH (a:User) RETURN a, a.age, count(*) AS n");
    let columns: Vec<&str> = q.returns.iter().map(|r| r.column.as_str()).collect();

    assert_eq!(columns, ["a", "a.age", "n"]);
    assert_eq!(q.returns[0].expr.ty, ValueType::Node);
    assert_eq!(q.returns[1].expr.ty, ValueType::Scalar(PropertyKind::Long));
    assert!(q.returns[2].expr.has_aggregate());
}


#[test]
fn two_columns_with_one_name_are_a_mistake() {
    assert_eq!(
        mistake("MATCH (a:User) RETURN a.age, a.age").0,
        Code::DuplicateColumn
    );
}


#[test]
fn count_is_only_for_return_and_order_by() {
    assert_eq!(
        mistake("MATCH (a:User) WHERE count(*) > 1 RETURN a"),
        (Code::AggregateOutOfPlace, "count")
    );
    assert_eq!(
        mistake("MATCH (a:User) RETURN count(count(*))").0,
        Code::AggregateOutOfPlace
    );
}


#[test]
fn an_unknown_function_points_at_its_name() {
    assert_eq!(
        mistake("MATCH (a:User) RETURN lower(a.status)"),
        (Code::UnknownFunction, "lower")
    );
}


#[test]
fn order_by_an_alias_sorts_on_its_column() {
    let q = check("MATCH (a:User) RETURN a.status AS s, count(*) AS n ORDER BY n DESC, s");

    assert!(matches!(q.order[0].key, OrderKey::Column(1)));
    assert!(q.order[0].descending);
    assert!(matches!(q.order[1].key, OrderKey::Column(0)));
}


// ---------------------------------------------------------------- not yet


#[test]
fn repeated_groups_arent_supported_yet() {
    assert_eq!(
        mistake("MATCH ((a:User)-[:FOLLOWS]->(b)){2} RETURN a").0,
        Code::NotSupported
    );
}


// ---------------------------------------------------------------- parameters


fn values(pairs: &[(&str, ParamValue)]) -> std::collections::BTreeMap<String, ParamValue> {
    pairs
        .iter()
        .map(|(name, value)| (name.to_string(), value.clone()))
        .collect()
}


/// The rule broken by these values, and the text the error points at.
fn bad_values(query: &str, given: &[(&str, ParamValue)]) -> (Code, String) {
    let error = check_parameters(&check(query), &values(given)).expect_err(query);

    (
        error.code,
        error.at.map_or(String::new(), |at| query[at].to_string()),
    )
}


#[test]
fn a_parameter_takes_the_kind_it_is_compared_with() {
    let q = check("MATCH (a:User) WHERE a.age > $min AND a.status = $status RETURN a");

    assert_eq!(q.parameters["min"].expected, Some(PropertyKind::Long));
    assert_eq!(q.parameters["status"].expected, Some(PropertyKind::String));
}


#[test]
fn a_parameter_used_as_two_kinds_is_a_mistake() {
    assert_eq!(
        mistake("MATCH (a:User) WHERE a.age > $x AND a.status = $x RETURN a"),
        (Code::WrongType, "$x")
    );
}


#[test]
fn values_of_the_right_kind_pass() {
    let q = check("MATCH (a:User) WHERE a.age > $min AND a.status = $status AND $flag RETURN a");
    let given = values(&[
        ("min", ParamValue::Float(30.5)),
        ("status", ParamValue::Text("active".into())),
        ("flag", ParamValue::Boolean(true)),
    ]);

    assert_eq!(check_parameters(&q, &given), Ok(vec![]));
}


#[test]
fn a_missing_value_points_at_its_parameter() {
    assert_eq!(
        bad_values("MATCH (a:User) WHERE a.age > $min RETURN a", &[]),
        (Code::MissingParameter, "$min".to_string())
    );
}


#[test]
fn a_value_of_the_wrong_kind_points_at_its_parameter() {
    assert_eq!(
        bad_values(
            "MATCH (a:User) WHERE a.age > $min RETURN a",
            &[("min", ParamValue::Text("abc".into()))]
        ),
        (Code::WrongType, "$min".to_string())
    );
}


#[test]
fn null_is_a_value_of_every_kind() {
    let q = check("MATCH (a:User) WHERE a.age > $min RETURN a");

    assert!(check_parameters(&q, &values(&[("min", ParamValue::Null)])).is_ok());
}


#[test]
fn a_value_the_query_doesnt_use_is_a_warning() {
    let q = check("MATCH (a:User) RETURN a");
    let warnings = check_parameters(&q, &values(&[("extra", ParamValue::Integer(1))])).unwrap();

    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].code, WarningCode::UnusedParameter);
}


// ---------------------------------------------------------------- grouping and sorting


#[test]
fn with_distinct_order_by_needs_a_column() {
    assert_eq!(
        mistake("MATCH (a:User) RETURN DISTINCT a.status ORDER BY a.age"),
        (Code::OrderNotReturned, "a.age")
    );
}


#[test]
fn with_count_order_by_needs_a_column() {
    assert_eq!(
        mistake("MATCH (a:User) RETURN a.status, count(*) ORDER BY a.age").0,
        Code::OrderNotReturned
    );
}


#[test]
fn a_column_written_the_same_way_is_that_column() {
    let q = check("MATCH (a:User) RETURN a.status, count(*) ORDER BY count(*) DESC, a.status");

    assert!(matches!(q.order[0].key, OrderKey::Column(1)));
    assert!(matches!(q.order[1].key, OrderKey::Column(0)));
}


#[test]
fn without_grouping_order_by_can_sort_on_anything() {
    let q = check("MATCH (a:User) RETURN a.status ORDER BY a.age");

    assert!(matches!(q.order[0].key, OrderKey::Expr(_)));
}


#[test]
fn order_by_count_needs_count_in_return() {
    assert_eq!(
        mistake("MATCH (a:User) RETURN a ORDER BY count(*)").0,
        Code::AggregateOutOfPlace
    );
}


#[test]
fn a_column_cant_mix_count_with_one_matchs_value() {
    assert_eq!(
        mistake("MATCH (a:User) RETURN count(*) > a.age").0,
        Code::MixedAggregate
    );
    check("MATCH (a:User) RETURN count(*) > 3");
}


// ---------------------------------------------------------------- warnings


fn warnings(query: &str) -> Vec<WarningCode> {
    check(query).warnings.iter().map(|w| w.code).collect()
}


#[test]
fn patterns_nothing_links_warn() {
    let q = check("MATCH (a:User), (d:Device) RETURN a, d");

    assert_eq!(q.warnings.len(), 1);
    assert_eq!(q.warnings[0].code, WarningCode::UnlinkedPatterns);
    assert_eq!(
        &"MATCH (a:User), (d:Device) RETURN a, d"[q.warnings[0].at.clone().unwrap()],
        "(d:Device)"
    );
}


#[test]
fn patterns_linked_by_a_variable_or_a_condition_dont_warn() {
    assert_eq!(warnings("MATCH (a:User), (a)-[:USES]->(d) RETURN d"), []);
    assert_eq!(
        warnings("MATCH (a:User), (b:User) WHERE a.age = b.age RETURN a, b"),
        []
    );
}


#[test]
fn comparing_with_null_warns() {
    assert_eq!(
        warnings("MATCH (a:User) WHERE a.status = NULL RETURN a"),
        [WarningCode::ComparedWithNull]
    );
    assert_eq!(
        warnings("MATCH (a:User) WHERE a.status IS NULL RETURN a"),
        []
    );
}


#[test]
fn limit_without_order_by_warns() {
    assert_eq!(
        warnings("MATCH (a:User) RETURN a LIMIT 5"),
        [WarningCode::LimitWithoutOrder]
    );
    assert_eq!(
        warnings("MATCH (a:User) RETURN a ORDER BY a.age LIMIT 5"),
        []
    );
}


#[test]
fn unbounded_reachability_narrows_types_through_cycles_and_zero_steps() {
    let q = check("MATCH ANY SHORTEST (a:User)-[:USES]->*(d) RETURN d");
    assert_eq!(types(&q, "d"), ["User", "Device"]);
    assert_eq!(q.paths[0].hops[0].max, None);

    let q = check("MATCH (a:User)-[:USES]->+(d) RETURN DISTINCT d");
    assert_eq!(types(&q, "d"), ["Device"]);
    let q = check("MATCH (d:Device)<-[]-+(x) RETURN count(DISTINCT x)");
    assert_eq!(types(&q, "x"), ["User"]);
    assert_eq!(link_types(&q, 0), ["FOLLOWS", "USES"]);

    let q = check("MATCH ANY SHORTEST (d:Device)-[]-*(x:Company) RETURN x");
    assert_eq!(link_types(&q, 0), ["FOLLOWS", "USES", "WORKS_AT"]);
    assert_eq!(
        mistake("MATCH ANY SHORTEST (d:Device)-[:USES]->+(x) RETURN x").0,
        Code::NoLinkType
    );
}


#[test]
fn rejects_unbounded_walk_multiplicity() {
    for text in [
        "MATCH (a:User)-[]->*(b) RETURN count(b)",
        "MATCH (a:User)-[]->+(b) RETURN DISTINCT count(*)",
        "MATCH (a:User)-[]->{2,}(b) RETURN DISTINCT b",
        "MATCH ALL SHORTEST (a:User)-[]->*(b) RETURN b",
    ] {
        assert_eq!(mistake(text).0, Code::BadRepeat, "{text}");
    }
}
