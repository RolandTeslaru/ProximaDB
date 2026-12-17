<p align="center"><img src="docs/header.jpg" alt="Proxima Centauri b with Proxima Centauri behind it" width="100%"></p>
<p align="center"><sub>Artist's impression of Proxima Centauri b. Image: ESO/M. Kornmesser, <a href="https://creativecommons.org/licenses/by/4.0/">CC BY 4.0</a>.</sub></p>

# ProximaDB

ProximaDB is an in-memory graph database written in Rust. It loads a graph from Parquet files and
answers queries written in a subset of GQL (ISO/IEC 39075). You can query it over HTTP, explore
results in the [playground](playground/README.md), or embed it in a Rust application.

**How is Dan connected to device `d1`?** In the sample graph, Dan has no direct link to a device.
This query follows up to six outgoing `FOLLOWS` or `USES` links to find a shortest path.

```gql
MATCH ANY SHORTEST
  (u:User {nodeId: 'dan'})-[:FOLLOWS|USES]->{1,6}(d:Device {nodeId: 'd1'})
RETURN u, d
```

```text
(dan:User) ──FOLLOWS──▶ (ana:User) ──USES──▶ (d1:Device)
```

The result has one row with Dan and the device. The accompanying graph includes Ana and both
links, so the playground can draw the connection.


## Quickstart

On macOS or Linux, start in the repository root with Rust installed through rustup and Python 3
available. The [toolchain file](rust-toolchain.toml) selects the Rust version. The sample data
generator uses DuckDB to write 1,411 nodes and 4,850 links to `playground/data`.

```sh
python3 -m venv target/demo-env
target/demo-env/bin/python -m pip install duckdb
target/demo-env/bin/python playground/data/generate.py

cargo run --release --locked -p proxima-server -- \
  --schema playground/data/schema.json --data playground/data
```

In a second terminal, run the same query with parameters.

```sh
curl -sS http://127.0.0.1:7600/gql \
  -H 'Content-Type: application/json' \
  -d '{
    "query": "MATCH ANY SHORTEST (u:User {nodeId: $user})-[:FOLLOWS|USES]->{1,6}(d:Device {nodeId: $device}) RETURN u, d",
    "params": {"user": "dan", "device": "d1"}
  }'
```

Look for `stats.path_length` equal to `2`. The response also contains `columns`, `rows`, `graph`
and `parsed`. Send `"analyze_only": true` to inspect the syntax tree, type checks and warnings
without executing the query.

To explore the graph visually, run the following from the repository root with Node.js and npm installed.

```sh
cd playground/ui
npm ci
npm run dev
```

Open the URL Vite prints, choose **Examples → Shortest path**, then **Run**. Right-click Ana
and choose **Search Around** to add her neighbors to the graph.

The server listens on `127.0.0.1:7600` by default. Its HTTP API is read-only and has no authentication.


## Querying a graph

To count everyone and everything connected to Ana, follow all link types in both directions
until the search runs out of new nodes.

```gql
MATCH ANY SHORTEST (a:User {nodeId: 'ana'})-[]-*(b)
RETURN count(DISTINCT b) AS nodes
```

This returns `1411` on the sample graph. The `*` includes the starting node. Add `WHERE b <> a`
before `RETURN` to exclude it, or use `-[]->*` to follow only outgoing links.

Unbounded searches require a primary-key lookup for the start and a single repeated link pattern
where one route per endpoint suffices. Queries that count every walk need an explicit upper bound.
The [playground guide](playground/README.md) covers more examples and current limits.


## Loading your own data

Describe the graph in a [JSON schema](crates/proxima-server/src/schema_file.rs). Each node type
names a Parquet file, a primary key and the properties to load. A link can come from a file of
key pairs, a foreign key on either endpoint, or an intermediate object such as a purchase linking
a user to a product. The [sample generator](playground/data/generate.py) shows all three.

Pass `--snapshot target/demo.proxima` alongside `--schema` and `--data` to save the packed graph
on first load. On later starts the server prefers an existing snapshot, even if the Parquet files
have changed. Use a new snapshot path to load fresh data.

| HTTP request | Result |
| --- | --- |
| `GET /health` | Node and link counts |
| `GET /schema` | Loaded types, properties and link endpoints |
| `GET /node?type=User&key=ana` | One node's properties |
| `POST /gql` | Query results, graph, timing and diagnostics |


## How it works

- **[Storage](crates/proxima-core/src/graph.rs).** Each link type has forward and reverse
  compressed sparse row (CSR) tables. A node's neighbors occupy a contiguous slice in each
  table. Apache Arrow columns hold primary keys and properties.
- **[Queries](crates/proxima-planner/src/lib.rs).** The [GQL frontend](crates/proxima-gql/src/lib.rs)
  resolves names and checks types against the graph schema. The planner selects a scan,
  a breadth-first search or general pattern matching. Apache DataFusion handles filtering,
  grouping and sorting over Arrow batches.
- **[Live edits](crates/proxima-kinetic/src/lib.rs).** The Rust API accepts atomic batches of
  edits through a single writer. Each query keeps a consistent view while the writer publishes
  changes. Rebuilds fold edits into a new packed graph and replay writes that arrived during the
  build. Edits live in memory until the application saves a snapshot and its sequence numbers.


## Reachability benchmark

A directed GQL query counted **904,882 reachable nodes in 10.23 ms median** (11.17 ms p95)
over local HTTP on an Apple M3 Pro with 12 workers. The synthetic graph contained 1.84 million
nodes and 11.12 million directed links.

```gql
MATCH ANY SHORTEST (a:User {nodeId: $id})-[]->*(b)
WHERE b <> a
RETURN count(DISTINCT b)
```

Of 40 starting nodes, 19 hubs each reached exactly 904,882 other nodes. The latency figures cover
those 19 hubs, with seven timed requests per hub across three server launches (399 requests).
All 840 timed counts across the full set of starts matched a reference breadth-first search.

The release build used `-C target-cpu=native`. One client sent requests sequentially over a persistent
connection, with one warm-up per start per launch. Timing ran from sending the request to receiving
the full response, including parsing, planning, traversal and JSON serialization. The query returned
a single count. Returning individual nodes or reconstructing paths costs extra.

---

Run the Rust test suite with `cargo test --locked --workspace`. The earlier Cypher implementation
and its documentation are on the [prototype branch](https://github.com/RolandTeslaru/ProximaDB/tree/prototype).
