// Example queries in GQL, on the playground graph (playground/data).

export interface Example {
  title: string;
  query: string;
  params?: Record<string, unknown>;
}

export const EXAMPLES: Example[] = [
  { title: "One node by key", query: "MATCH (a:User {nodeId: 'ana'}) RETURN a" },
  { title: "Every active user", query: "MATCH (a:User WHERE a.status = 'active') RETURN a" },
  { title: "Who ana follows", query: "MATCH (a:User {nodeId: 'ana'})-[:FOLLOWS]->(b) RETURN b" },
  { title: "Who follows ana", query: "MATCH (a:User {nodeId: 'ana'})<-[:FOLLOWS]-(b) RETURN b" },
  { title: "Any outgoing link", query: "MATCH (a:User {nodeId: 'ana'})-[]->(b) RETURN b" },
  { title: "One or two steps", query: "MATCH (a:User {nodeId: 'ana'})-[:FOLLOWS]->{1,2}(b) RETURN b" },
  {
    title: "Count, not the start",
    query: "MATCH (a:User {nodeId: 'ana'})-[:FOLLOWS]->{1,3}(b) WHERE b <> a RETURN count(b)",
  },
  {
    title: "With a parameter",
    query: "MATCH (a:User {nodeId: $id})-[:FOLLOWS]->(b) RETURN b",
    params: { id: "ana" },
  },
  {
    title: "Connected component size",
    query: "MATCH ANY SHORTEST (a:User {nodeId: 'ana'})-[]-*(b) RETURN count(DISTINCT b)",
  },
  {
    title: "Shortest routes to 10 devices",
    query: "MATCH ANY SHORTEST (a:User {nodeId: 'ana'})-[]-*(b:Device) RETURN b ORDER BY b.nodeId LIMIT 10",
  },
  {
    title: "Shortest path",
    query: "MATCH ANY SHORTEST (a:User {nodeId: 'dan'})-[]->{1,6}(b:Device {nodeId: 'd1'}) RETURN a, b",
  },
  {
    title: "Who works at a company",
    query: "MATCH (a:Company {nodeId: 'co01'})<-[:WORKS_AT]-(b:User) RETURN b",
  },
  {
    title: "Products bought, through Purchase",
    query: "MATCH (a:User {nodeId: 'ana'})-[:`BOUGHT.a`|`BOUGHT.b`]->{2}(b:Product) RETURN b",
  },
  { title: "Posts a user wrote", query: "MATCH (a:User {nodeId: 'ana'})-[:WROTE]->(b:Post) RETURN b" },
  {
    title: "Count premium followers of a hub",
    query: "MATCH (a:User {nodeId: 'star'})<-[:FOLLOWS]-(b:User WHERE b.premium = true) RETURN count(b)",
  },
  {
    title: "Active users reached within 3 steps",
    query: "MATCH (a:User {nodeId: 'ana'})-[:FOLLOWS]->{1,3}(b:User WHERE b.status = 'active') RETURN DISTINCT b",
  },
  { title: "Users by status", query: "MATCH (u:User) RETURN u.status AS status, count(*) AS users ORDER BY users DESC" },
  { title: "Top scores", query: "MATCH (u:User) RETURN u.nodeId AS user, u.score AS score ORDER BY score DESC LIMIT 10" },
  { title: "A hub's followers (131)", query: "MATCH (a:User {nodeId: 'star'})<-[:FOLLOWS]-(b:User) RETURN b" },
];
