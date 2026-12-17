# Playground

A web app for trying GQL against proxima-server: a query editor, the answer as a graph and as a table, a node's
properties, and Search Around from a right-click.

| Folder | What |
|---|---|
| `data/` | `generate.py`, which writes a small sample graph (1,411 nodes, 7 node types, 11 declared link types) as Parquet, plus its `schema.json` |
| `ui/` | the app: Vite, React, Blueprint.js, XY Flow |

## Run it

1. The sample data, once (needs DuckDB: `pip install duckdb`):

       python3 playground/data/generate.py

2. The server, from the repository root:

       cargo run --release -p proxima-server -- --schema playground/data/schema.json --data playground/data

   It listens on `127.0.0.1:7600`. Add `--snapshot target/playground.proxima` to write a snapshot on the first run and
   start from it afterwards.

3. The app:

       cd playground/ui && npm install && npm run dev

   Open the address it prints. Vite sends `/gql`, `/schema`, `/node` and `/health` on to the server.

## Running queries

Choose **Run** or press Cmd/Ctrl + Enter to execute a query. **Inspect** shows tokens, the syntax tree,
the checked query and warnings without executing. Right-click a node to explore its neighbors.

Try a traversal with a grouped result on the sample graph.

```gql
MATCH (a:User {nodeId: 'ana'})-[:FOLLOWS]->{1,3}(b)
RETURN b.status AS status, count(DISTINCT b) AS users
ORDER BY users DESC
```

The same endpoint accepts JSON parameters.

```sh
curl -s http://127.0.0.1:7600/gql -H 'content-type: application/json' \
  -d '{"query":"MATCH (a:User {nodeId: $id})-[:FOLLOWS]->(b) RETURN b","params":{"id":"ana"}}'
```

The response contains `columns`, `rows`, `graph`, `stats` and `parsed`. The graph includes connecting nodes
and links for entity results. Scalar projections and counts only produce table rows. For grouped and
distinct results the graph keeps one representative match per returned row. `stats.total` counts rows
before pagination. `stats.rows` counts rows sent, capped at 10,000. Set `"analyze_only": true` to get
just the `parsed` diagnostics.

## Reachability and shortest paths

Start at one node selected by primary key. Use `-[]-*` to follow all link types in both directions
until there are no new nodes. This counts the entire connected component including Ana.

```gql
MATCH ANY SHORTEST (a:User {nodeId: 'ana'})-[]-*(b)
RETURN count(DISTINCT b)
```

Use `-[]->*` for outgoing links or `<-[]-*` for incoming links. The zero-length walk in `*` includes
the start. Use `WHERE b <> a` to exclude it. With `+` a cycle can lead back to the start.

```gql
MATCH ANY SHORTEST (a:User {nodeId: 'ana'})-[]-*(b:Device)
RETURN b ORDER BY b.nodeId LIMIT 10
```

Breadth-first search keeps one shortest route per endpoint. Counts need no parents. The canvas
reconstructs paths for the returned page only, keeping each link's original direction. Equal-length
routes may yield different valid paths. Endpoint filters do not restrict intermediate nodes.

Unbounded queries require one link pattern and a result that can use one route per endpoint, such as
`ANY SHORTEST`, `RETURN DISTINCT b` or `RETURN count(DISTINCT b)`. Queries that need every walk,
such as plain `RETURN count(b)`, still require an explicit upper bound and have an expansion budget.
Named paths and repeated groups are unsupported.
