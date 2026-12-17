//! The HTTP routes, called in process on a small graph loaded from Parquet.

use std::fs::File;
use std::path::Path;
use std::sync::Arc;

use arrow_array::{ArrayRef, Float64Array, Int64Array, RecordBatch, StringArray};
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use parquet::arrow::ArrowWriter;
use proxima_core::graph::Graph;
use proxima_core::keys::Key;
use proxima_kinetic::{Edit, NodeKey, Store};
use proxima_server::{router, router_with_store, schema_file};
use serde_json::{Value, json};
use tower::ServiceExt;


fn write(dir: &Path, file: &str, columns: Vec<(&str, ArrayRef)>) {
    let batch = RecordBatch::try_from_iter(columns).unwrap();
    let mut writer =
        ArrowWriter::try_new(File::create(dir.join(file)).unwrap(), batch.schema(), None).unwrap();

    writer.write(&batch).unwrap();
    writer.close().unwrap();
}


/// Users 101, 205, 333 with a status and a spend, devices d1, d2, follows, a device foreign key, and an
/// intermediary Ownership type, described by a schema file as the server reads it.
fn graph() -> Graph {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path();

    write(
        at,
        "users.parquet",
        vec![
            ("nodeId", Arc::new(Int64Array::from(vec![101, 205, 333]))),
            (
                "status",
                Arc::new(StringArray::from(vec!["active", "banned", "active"])),
            ),
            (
                "spent",
                Arc::new(Float64Array::from(vec![12.5, 300.0, 0.0])),
            ),
            (
                "device_id",
                Arc::new(StringArray::from(vec!["d1", "d2", "d1"])),
            ),
        ],
    );
    write(
        at,
        "devices.parquet",
        vec![("nodeId", Arc::new(StringArray::from(vec!["d1", "d2"])))],
    );
    write(
        at,
        "follows.parquet",
        vec![
            ("src", Arc::new(Int64Array::from(vec![101, 205]))),
            ("dst", Arc::new(Int64Array::from(vec![205, 333]))),
        ],
    );
    write(
        at,
        "ownerships.parquet",
        vec![
            ("id", Arc::new(StringArray::from(vec!["o1"]))),
            ("user_id", Arc::new(Int64Array::from(vec![101]))),
            ("device_id", Arc::new(StringArray::from(vec!["d2"]))),
        ],
    );

    let schema = json!({
        "node_types": [
            {"name": "User", "file": "users.parquet", "primary_key": "nodeId",
             "properties": {"status": "string", "spent": "double"}},
            {"name": "Device", "file": "devices.parquet", "primary_key": "nodeId"},
            {"name": "Ownership", "file": "ownerships.parquet", "primary_key": "id"}
        ],
        "link_types": [
            {"name": "FOLLOWS", "from_type": "User", "to_type": "User",
             "backing": {"dataset": {"file": "follows.parquet", "a": "src", "b": "dst"}}},
            {"name": "USES", "from_type": "User", "to_type": "Device",
             "backing": {"foreign_key": {"side": "a", "property": "device_id"}}},
            {"name": "OWNS", "from_type": "User", "to_type": "Device",
             "backing": {"object": {"type": "Ownership", "a": "user_id", "b": "device_id"}}}
        ]
    });

    std::fs::write(at.join("schema.json"), schema.to_string()).unwrap();

    let schema = schema_file::read(&at.join("schema.json")).unwrap();
    let (graph, _) = proxima_load::load(at, &schema).unwrap();

    graph
}


async fn call(request: Request<Body>) -> (StatusCode, Value) {
    send(router(Arc::new(graph())), request).await
}


async fn send(app: axum::Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();

    (status, serde_json::from_slice(&body).unwrap())
}


async fn get(uri: &str) -> (StatusCode, Value) {
    call(Request::get(uri).body(Body::empty()).unwrap()).await
}


async fn gql(query: &str) -> (StatusCode, Value) {
    let body = json!({"query": query}).to_string();
    let request = Request::post("/gql")
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap();

    call(request).await
}


#[tokio::test]
async fn health_counts_the_graph() {
    let (status, body) = get("/health").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["nodes"], 3 + 2 + 1);
    assert_eq!(body["link_types"], 4);
}


#[tokio::test]
async fn the_schema_lists_types_properties_and_object_backed_links() {
    let (_, body) = get("/schema").await;

    assert_eq!(body["nodeTypes"][0]["name"], "User");
    assert_eq!(body["nodeTypes"][0]["properties"]["spent"], "double");
    assert!(
        body["linkTypes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["name"] == "OWNS.a")
    );
    assert_eq!(
        body["throughLinks"][0],
        json!({"name": "OWNS", "fromType": "User", "toType": "Device", "through": "Ownership"})
    );
}


#[tokio::test]
async fn a_node_by_its_key_shows_its_properties() {
    let (status, body) = get("/node?type=User&key=205").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["properties"],
        json!({"status": "banned", "spent": 300.0})
    );
}


#[tokio::test]
async fn an_unknown_node_is_404() {
    assert_eq!(
        get("/node?type=User&key=999").await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get("/node?type=User&key=abc").await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(get("/node?type=Nope&key=1").await.0, StatusCode::NOT_FOUND);
}


#[tokio::test]
async fn a_gql_mistake_says_where_it_is() {
    let (status, body) = gql("MATCH (a RETURN a").await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["at"], 9);
}


#[tokio::test]
async fn valid_gql_answers_with_its_tokens_and_tree() {
    let (status, body) = gql("MATCH (a:User)-[:FOLLOWS]->(b) RETURN b").await;

    assert_eq!(status, StatusCode::OK);

    let tokens = body["parsed"]["tokens"].as_array().unwrap();

    assert_eq!(tokens[0]["token"], r#"Word("MATCH")"#);
    assert_eq!(tokens[0]["text"], "MATCH");
    assert_eq!(
        (&tokens[1]["start"], &tokens[1]["end"]),
        (&6.into(), &7.into())
    );
    assert_eq!(tokens[1]["token"], "LeftParen");
    assert!(
        tokens
            .iter()
            .any(|t| t["token"] == "RightArrow" && t["text"] == "->")
    );

    let path = &body["parsed"]["tree"]["matches"][0]["patterns"][0]["path"]["elements"];

    assert_eq!(path[0]["Node"]["labels"]["Label"]["text"], "User");
    assert_eq!(path[1]["Link"]["labels"]["Label"]["text"], "FOLLOWS");
    assert_eq!(path[1]["Link"]["direction"], "Right");
}


#[tokio::test]
async fn valid_gql_answers_with_its_checked_query() {
    let (status, body) = gql("MATCH (a:User)-[:USES]->(d) WHERE a.spent > 10 RETURN d").await;

    assert_eq!(status, StatusCode::OK);

    let checked = &body["parsed"]["checked"];

    assert_eq!(checked["variables"][1]["name"], "d");
    assert_eq!(checked["variables"][1]["node_types"], json!(["Device"]));
    assert_eq!(
        checked["paths"][0]["hops"][0]["link_types"],
        json!(["USES"])
    );
    assert_eq!(checked["filters"][0]["compare"], "Greater");
    assert_eq!(checked["filters"][0]["left"]["type"], "double");
    assert_eq!(checked["returns"][0]["column"], "d");
}


#[tokio::test]
async fn a_query_that_doesnt_fit_the_graph_says_which_rule_and_where() {
    let query = "MATCH (a:Usr) RETURN a";
    let (status, body) = gql(query).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "UnknownNodeType");

    let (at, end) = (
        body["at"].as_u64().unwrap() as usize,
        body["end"].as_u64().unwrap() as usize,
    );

    assert_eq!(&query[at..end], "Usr");
}


async fn gql_with(query: &str, params: Value) -> (StatusCode, Value) {
    let body = json!({"query": query, "params": params}).to_string();
    let request = Request::post("/gql")
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap();

    call(request).await
}


#[tokio::test]
async fn parameters_are_checked_against_the_query() {
    let query = "MATCH (a:User) WHERE a.spent > $min RETURN a";

    let (status, body) = gql_with(query, json!({"min": 10})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["parsed"]["checked"]["parameters"]["min"], "double");

    let (status, body) = gql_with(query, json!({"min": "lots"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "WrongType");

    let (status, body) = gql_with(query, json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "MissingParameter");
}


#[tokio::test]
async fn warnings_come_back_with_the_answer() {
    let (status, body) = gql("MATCH (a:User), (d:Device) RETURN a, d LIMIT 3").await;

    assert_eq!(status, StatusCode::OK);

    let codes: Vec<&str> = body["parsed"]["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["code"].as_str().unwrap())
        .collect();

    assert_eq!(codes, ["UnlinkedPatterns", "LimitWithoutOrder"]);
}


#[tokio::test]
async fn a_running_router_reads_committed_edits_before_and_after_a_rebuild() {
    let graph = graph();
    let user = graph.node_type_id("User").unwrap();
    let store = Arc::new(Store::new(graph));
    let app = router_with_store(store.clone());
    let added = NodeKey::new(user, Key::Int(444));

    store
        .apply(
            [(user, 1)],
            vec![
                Edit::DeleteNode(NodeKey::new(user, Key::Int(205))),
                Edit::AddNode(added.clone()),
                Edit::SetProperty {
                    node: added,
                    property: "status".into(),
                    value: proxima_kinetic::Value::Str("new".into()),
                },
            ],
        )
        .unwrap();

    let read = |uri: &str| send(app.clone(), Request::get(uri).body(Body::empty()).unwrap());
    for packed in [false, true] {
        if packed {
            store.rebuild().unwrap();
        }

        let (_, health) = read("/health").await;
        assert_eq!(health["nodes"], 6);
        assert_eq!(health["links"], 4);
        assert_eq!(
            read("/node?type=User&key=205").await.0,
            StatusCode::NOT_FOUND
        );
        let (status, node) = read("/node?type=User&key=444").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(node["properties"], json!({"status":"new","spent":null}));
    }
}


async fn answer(query: &str) -> Value {
    let (status, body) = gql(query).await;
    assert_eq!(status, StatusCode::OK, "{query}: {body}");
    body
}


#[tokio::test]
async fn executes_a_parameterized_walk_and_only_draws_the_returned_page() {
    let query = "MATCH (a:User {nodeId: $id})-[:FOLLOWS]->{1,2}(b) RETURN b, b.status AS name ORDER BY b.nodeId DESC LIMIT 1";
    let (status, body) = gql_with(query, json!({"id":101})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["columns"], json!(["b", "name"]));
    assert_eq!(body["rows"][0][0]["key"], "333");
    assert_eq!(body["rows"][0][1], "active");
    assert_eq!(body["stats"]["rows"], 1);
    assert_eq!(body["stats"]["total"], 2);
    assert_eq!(body["stats"]["truncated"], true);
    assert_eq!(body["graph"]["nodes"].as_array().unwrap().len(), 3);
    assert_eq!(body["graph"]["links"].as_array().unwrap().len(), 2);

    let page = answer("MATCH (u:User) RETURN u ORDER BY u.nodeId OFFSET 1 LIMIT 1").await;
    assert_eq!(page["rows"][0][0]["key"], "205");
    assert_eq!(page["graph"]["nodes"].as_array().unwrap().len(), 1);
}


#[tokio::test]
async fn filters_and_groups_on_typed_columns_and_counts_empty_inputs() {
    let grouped =
        answer("MATCH (u:User) RETURN u.status AS status, count(*) AS n ORDER BY n DESC").await;
    assert_eq!(grouped["rows"], json!([["active", 2], ["banned", 1]]));
    assert_eq!(grouped["graph"]["nodes"], json!([]));

    let distinct = answer("MATCH (u:User WHERE u.spent > 1 AND NOT u.status = 'other') RETURN DISTINCT u.status ORDER BY u.status").await;
    assert_eq!(distinct["rows"], json!([["active"], ["banned"]]));

    let count = answer("MATCH (u:User)-[:USES]->(d) RETURN count(d), count(DISTINCT d)").await;
    assert_eq!(count["rows"], json!([[3, 2]]));

    let empty = answer("MATCH (u:User {nodeId: 999}) RETURN count(u.status) AS n").await;
    assert_eq!(empty["rows"], json!([[0]]));
    let missing = answer("MATCH (u:User) WHERE u.status = NULL RETURN u").await;
    assert_eq!(missing["rows"], json!([]));
}


#[tokio::test]
async fn joins_shared_variables_and_preserves_the_original_link_direction() {
    let body = answer("MATCH (d:Device {nodeId: 'd1'})<-[r:USES]-(a) MATCH (a)-[:FOLLOWS]->(b) WHERE a <> b RETURN r, b.nodeId").await;
    assert_eq!(body["rows"][0][0]["type"], "USES");
    assert_eq!(body["rows"][0][0]["from"], "0:101");
    assert_eq!(body["rows"][0][0]["to"], "1:d1");
    assert_eq!(body["rows"][0][1], 205);
    assert_eq!(body["stats"]["rows"], 1);

    let repeated = answer("MATCH (a:User)-[:FOLLOWS]->(a) RETURN a").await;
    assert_eq!(repeated["rows"], json!([]));
    let either =
        answer("MATCH (u:User {nodeId: 205})-[:FOLLOWS]-(b) RETURN b.nodeId ORDER BY b.nodeId")
            .await;
    assert_eq!(either["rows"], json!([[101], [333]]));
}


#[tokio::test]
async fn shortest_paths_zero_hops_and_object_backed_links() {
    let shortest = answer(
        "MATCH ANY SHORTEST (a:User {nodeId: 101})-[:FOLLOWS]->{1,5}(b:User {nodeId:333}) RETURN b",
    )
    .await;
    assert_eq!(shortest["stats"]["path_length"], 2);
    assert_eq!(shortest["graph"]["links"].as_array().unwrap().len(), 2);

    let zero = answer(
        "MATCH (a:User {nodeId:101})-[:FOLLOWS]->{0,1}(b) RETURN b.nodeId ORDER BY b.nodeId",
    )
    .await;
    assert_eq!(zero["rows"], json!([[101], [205]]));

    let through =
        answer("MATCH (u:User {nodeId:101})-[:`OWNS.a`|`OWNS.b`]->{2}(d:Device) RETURN d").await;
    assert_eq!(through["rows"][0][0]["key"], "d2");
    assert_eq!(through["graph"]["links"].as_array().unwrap().len(), 2);
}


#[tokio::test]
async fn gql_uses_one_live_view_through_rebuilds() {
    let graph = graph();
    let user = graph.node_type_id("User").unwrap();
    let follows = graph.link_type_id("FOLLOWS").unwrap();
    let store = Arc::new(Store::new(graph));
    let app = router_with_store(store.clone());
    let ana = NodeKey::new(user, Key::Int(101));
    let added = NodeKey::new(user, Key::Int(9_007_199_254_740_993));

    store
        .apply(
            [(user, 7)],
            vec![
                Edit::DeleteNode(NodeKey::new(user, Key::Int(205))),
                Edit::AddNode(added.clone()),
                Edit::SetProperty {
                    node: added.clone(),
                    property: "status".into(),
                    value: proxima_kinetic::Value::Str("new".into()),
                },
                Edit::AddLink {
                    link_type: follows,
                    from: ana,
                    to: added,
                },
            ],
        )
        .unwrap();

    for packed in [false, true] {
        if packed {
            store.rebuild().unwrap();
        }
        let query = "MATCH (u:User {nodeId:101})-[:FOLLOWS]->(b) WHERE b.spent IS NULL RETURN b.nodeId, b.status";
        let request = Request::post("/gql")
            .header("content-type", "application/json")
            .body(Body::from(json!({"query":query}).to_string()))
            .unwrap();
        let (status, body) = send(app.clone(), request).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["rows"], json!([[9_007_199_254_740_993i64, "new"]]));
    }
}


#[tokio::test]
async fn inspection_skips_execution_but_keeps_diagnostics() {
    let request = Request::post("/gql")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "query":"MATCH (u:User) RETURN u LIMIT 1",
                "analyze_only":true,
            })
            .to_string(),
        ))
        .unwrap();
    let (status, body) = call(request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["parsed"]["warnings"][0]["code"], "LimitWithoutOrder");
    assert!(body.get("rows").is_none());
}


#[tokio::test]
async fn label_scans_keep_live_keys_and_properties_aligned() {
    let graph = graph();
    let user = graph.node_type_id("User").unwrap();
    let store = Arc::new(Store::new(graph));
    let fresh = NodeKey::new(user, Key::Int(500));
    store
        .apply(
            [(user, 8)],
            vec![
                Edit::DeleteNode(NodeKey::new(user, Key::Int(205))),
                Edit::AddNode(fresh.clone()),
                Edit::SetProperty {
                    node: fresh,
                    property: "status".into(),
                    value: proxima_kinetic::Value::Str("fresh".into()),
                },
            ],
        )
        .unwrap();

    let query =
        "MATCH (u:User) WHERE u.status <> 'banned' RETURN u, u.nodeId, u.status ORDER BY u.nodeId";
    let request = Request::post("/gql")
        .header("content-type", "application/json")
        .body(Body::from(json!({"query":query}).to_string()))
        .unwrap();
    let (status, body) = send(router_with_store(store), request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["rows"][2][0]["key"], "500");
    assert_eq!(body["rows"][2][1], 500);
    assert_eq!(body["rows"][2][2], "fresh");
    assert_eq!(body["graph"]["nodes"][2]["properties"]["status"], "fresh");
}


#[tokio::test]
async fn unbounded_bfs_counts_endpoints_and_preserves_depth_semantics() {
    let cases = [
        (
            "MATCH ANY SHORTEST (a:User {nodeId:101})-[]-*(b) RETURN count(DISTINCT b)",
            6,
        ),
        (
            "MATCH (a:User {nodeId:101})-[]-*(b) WHERE a <> b RETURN count(DISTINCT b)",
            5,
        ),
        (
            "MATCH (a:User {nodeId:101})-[:FOLLOWS]->+(b) RETURN count(DISTINCT b)",
            2,
        ),
        (
            "MATCH ANY SHORTEST (a:User {nodeId:101})-[:FOLLOWS]->*(b) RETURN count(*)",
            3,
        ),
        (
            "MATCH ANY SHORTEST (a:User {nodeId:101})-[:FOLLOWS]->{0,1}(b) RETURN count(b)",
            2,
        ),
        (
            "MATCH (a:User {nodeId:101})-[]->*(b:Device) RETURN count(DISTINCT b)",
            2,
        ),
        (
            "MATCH (a:User {nodeId:999})-[]-*(b) RETURN count(DISTINCT b)",
            0,
        ),
        (
            "MATCH (a:User)-[]-*(b:User) WHERE a.nodeId = 101 AND a <> b AND b.status = 'active' RETURN count(DISTINCT b)",
            1,
        ),
        (
            "MATCH (a:User {nodeId:101})-[]-*(b) WHERE a.nodeId = 333 RETURN count(DISTINCT b)",
            0,
        ),
    ];
    for (query, count) in cases {
        let body = answer(query).await;
        assert_eq!(body["rows"], json!([[count]]), "{query}");
        assert_eq!(body["graph"]["nodes"], json!([]));
        assert_eq!(body["graph"]["links"], json!([]));
    }

    let (status, body) = gql("MATCH (a:User)-[]-*(b) RETURN DISTINCT b").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"].as_str().unwrap().contains("primary key"));
}


#[tokio::test]
async fn reconstructs_only_the_returned_page_in_stored_edge_direction() {
    let query = "MATCH ANY SHORTEST (a:User {nodeId:333})<-[:FOLLOWS]-*(b) WHERE a <> b RETURN b ORDER BY b.nodeId DESC LIMIT 1";
    let first = answer(query).await;
    assert_eq!(first["stats"]["total"], 2);
    assert_eq!(first["graph"]["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(first["graph"]["links"].as_array().unwrap().len(), 1);
    assert_eq!(first["graph"]["links"][0]["from"], "0:205");
    assert_eq!(first["graph"]["links"][0]["to"], "0:333");

    let second = answer("MATCH ANY SHORTEST (a:User {nodeId:333})<-[:FOLLOWS]-*(b) WHERE a <> b RETURN b ORDER BY b.nodeId DESC OFFSET 1 LIMIT 1").await;
    assert_eq!(second["rows"][0][0]["key"], "101");
    assert_eq!(second["graph"]["links"].as_array().unwrap().len(), 2);

    let path = answer("MATCH ANY SHORTEST (a:Device {nodeId:'d2'})-[:USES|FOLLOWS]-*(b:User {nodeId:333}) RETURN a,b").await;
    assert_eq!(path["stats"]["path_length"], 2);
    let links = &path["graph"]["links"];
    assert_eq!(links[0]["type"], "USES");
    assert_eq!(links[0]["to"], "1:d2");
    assert_eq!(links[1]["type"], "FOLLOWS");
    assert_eq!(links[0]["from"], "0:205");
    assert_eq!(links[1]["from"], "0:205");
    assert_eq!(links[1]["to"], "0:333");
}
