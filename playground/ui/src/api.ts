// Typed calls to proxima-server (proxied by Vite): POST /gql, GET /schema, GET /node.

export type Role = "start" | "match" | "via";

export interface ResultNode {
  id: string;
  type: string;
  key: string;
  role: Role;
}

export interface ResultLink {
  type: string;
  from: string;
  to: string;
  occurrence: number;
}

export type ResultCell = string | number | boolean | null | ResultNode | ResultLink;

export interface QueryResult {
  properties: Map<string, Properties>;
  columns: string[];
  rows: ResultCell[][];
  warnings: QueryWarning[];
  nodes: ResultNode[];
  links: ResultLink[];
  count: number;
  truncated: boolean;
  path_length?: number;
  /** Engine time, from the response's statistics. */
  engineMicros: number | null;
}

export type Properties = Record<string, string | null>;
type RawProperties = Record<string, string | number | boolean | null>;

function propertyText(values: RawProperties): Properties {
  return Object.fromEntries(Object.entries(values).map(([k, v]) => [k, v === null ? null : String(v)]));
}

/** A failed call, with the message the server sent. */
export class ApiError extends Error {}

async function errorMessage(response: Response): Promise<string> {
  const text = await response.text();

  try {
    const body = JSON.parse(text) as { error?: string; at?: number; end?: number; code?: string };
    if (body.error) {
      const rule = body.code ? `${body.code}: ` : "";
      const where =
        body.at === undefined ? "" : body.end === undefined ? ` (at byte ${body.at})` : ` (bytes ${body.at}..${body.end})`;
      return `${rule}${body.error}${where}`;
    }
  } catch {
    // Not JSON, e.g. the proxy's own error when ProximaDB isn't running.
  }

  return `${response.status} ${response.statusText}${text ? `: ${text}` : ""}`;
}

/** One token from proxima-gql's lexer: the token itself, the text it came from and its byte range. */
export interface ParsedToken {
  token: string;
  text: string;
  start: number;
  end: number;
}

/**
 * What proxima-gql made of a query: its tokens, its syntax tree, and the query checked against the graph (variables
 * with their node types, hops with their link types, typed filters and columns), each as JSON.
 */
export interface ParsedQuery {
  tokens: ParsedToken[];
  tree: object;
  checked: object;
  /** Valid, but probably not meant: patterns nothing links, comparisons with NULL, LIMIT without ORDER BY, … */
  warnings: QueryWarning[];
}

export interface QueryWarning {
  code: string;
  message: string;
  /** Where in the query, in bytes, when the warning is about one place. */
  at: number | null;
  end: number | null;
}

interface GqlResponse {
  parsed: ParsedQuery;
  columns: string[];
  rows: ResultCell[][];
  graph: { nodes: (ResultNode & { properties: RawProperties })[]; links: ResultLink[] };
  stats: { rows: number; total: number; engine_us: number; truncated: boolean; path_length?: number };
}

async function request(query: string, params: Record<string, unknown>, analyzeOnly: boolean) {
  const response = await fetch("/gql", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ query, params, analyze_only: analyzeOnly }),
  });

  if (!response.ok) throw new ApiError(await errorMessage(response));
  return response.json();
}

export async function analyzeQuery(query: string, params: Record<string, unknown>): Promise<ParsedQuery> {
  const body: Pick<GqlResponse, "parsed"> = await request(query, params, true);
  return body.parsed;
}

export async function runQuery(query: string, params: Record<string, unknown>): Promise<QueryResult> {
  const body: GqlResponse = await request(query, params, false);
  return {
    ...body.graph,
    properties: new Map(body.graph.nodes.map((node) => [node.id, propertyText(node.properties)])),
    columns: body.columns,
    rows: body.rows,
    warnings: body.parsed.warnings,
    count: body.stats.total,
    truncated: body.stats.truncated,
    path_length: body.stats.path_length,
    engineMicros: body.stats.engine_us,
  };
}

/** A property's kind: string, integer, long, double, boolean, date or timestamp. */
export type PropertyKind = string;

export interface Schema {
  nodeTypes: { name: string; primaryKey: string; primaryKeyKind: PropertyKind; properties: Record<string, PropertyKind> }[];
  /** Link types a query can name; an object-backed one appears as its `.a` and `.b` halves. */
  linkTypes: { name: string; fromType: string; toType: string }[];
  /** Object-backed link types, e.g. BOUGHT from User to Product through Purchase. */
  throughLinks: { name: string; fromType: string; toType: string; through: string }[];
}

export async function fetchSchema(): Promise<Schema> {
  const response = await fetch("/schema");

  if (!response.ok) {
    throw new ApiError(await errorMessage(response));
  }

  return (await response.json()) as Schema;
}

export async function fetchProperties(type: string, key: string): Promise<Properties> {
  const query = new URLSearchParams({ type, key });
  const response = await fetch(`/node?${query}`);

  if (!response.ok) {
    throw new ApiError(await errorMessage(response));
  }

  const body = (await response.json()) as { properties: RawProperties };
  return propertyText(body.properties);
}
