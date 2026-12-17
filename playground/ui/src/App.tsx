import { Callout, hideContextMenu, Intent, Menu, MenuItem, NonIdealState, showContextMenu, Tag } from "@blueprintjs/core";
import { useEffect, useMemo, useRef, useState, type MouseEvent } from "react";
import {
  ApiError,
  fetchSchema,
  analyzeQuery,
  runQuery,
  type ParsedQuery,
  type QueryResult,
  type Properties,
  type ResultNode,
  type Schema,
} from "./api";
import {
  canvasFromResult,
  canvasRows,
  EMPTY_CANVAS,
  mergeIntoCanvas,
  removeFromCanvas,
  type Canvas,
  type CanvasNode,
} from "./canvas";
import { EXAMPLES } from "./examples";
import { GraphView } from "./GraphView";
import { NodeMenu } from "./NodeMenu";
import { ParsedView } from "./ParsedView";
import { typeColours } from "./nodeTypes";
import { PropertiesPanel } from "./PropertiesPanel";
import { QueryEditor } from "./QueryEditor";
import { ResultsTable } from "./ResultsTable";
import { SEARCH_AROUND_LIMIT, searchAroundQuery, stepLabel, type Step } from "./searchAround";
import { RunQuery, runSummary, SearchHistory, type SearchAroundRun } from "./SearchHistory";

/** How long newly added nodes stay highlighted. */
const NEW_HIGHLIGHT_MS = 2500;

function parseParams(text: string): Record<string, unknown> {
  if (text.trim() === "") return {};

  const value: unknown = JSON.parse(text);

  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new ApiError('parameters must be a JSON object, like {"id": "ana"}');
  }

  return value as Record<string, unknown>;
}

/** The last thing done to the canvas other than a query: a Search Around, a removal or a clear. */
type Activity = { kind: "search"; run: SearchAroundRun } | { kind: "note"; text: string };

interface StatusProps {
  result: QueryResult | null;
  parsed: ParsedQuery | null;
  activity: Activity | null;
  error: string | null;
}

function Status({ result, parsed, activity, error }: StatusProps) {
  if (error) {
    return (
      <Callout intent={Intent.DANGER} icon="error" compact>
        {error}
      </Callout>
    );
  }

  if (parsed) {
    return (
      <div className="status-lines">
        <div className="status">
          <Tag minimal intent={Intent.SUCCESS} icon="tick">
            valid GQL, fits the graph
          </Tag>
          <Tag minimal>{parsed.tokens.length} tokens</Tag>
          {parsed.warnings.length > 0 && (
            <Tag minimal intent={Intent.WARNING} icon="warning-sign">
              {parsed.warnings.length} {parsed.warnings.length === 1 ? "warning" : "warnings"}
            </Tag>
          )}
          <span className="hint">Inspection only. Choose Run to execute this query.</span>
        </div>
        {parsed.warnings.map((warning, i) => (
          <Callout key={i} intent={Intent.WARNING} icon="warning-sign" compact>
            <strong>{warning.code}</strong>: {warning.message}
            {warning.at !== null && warning.end !== null && ` (bytes ${warning.at}..${warning.end})`}
          </Callout>
        ))}
      </div>
    );
  }

  return (
    <div className="status-lines">
      {result ? (
        <div className="status">
          <Tag minimal icon="code">
            query
          </Tag>
          <Tag minimal intent={Intent.PRIMARY}>
            {result.rows.length} of {result.count} rows
          </Tag>
          {result.engineMicros !== null && <Tag minimal>engine {result.engineMicros} µs</Tag>}
          {result.path_length !== undefined && <Tag minimal>path length {result.path_length}</Tag>}
          <Tag minimal intent={result.truncated ? Intent.WARNING : Intent.NONE}>
            {result.truncated ? "truncated" : "not truncated"}
          </Tag>
          <Tag minimal>
            {result.nodes.length} nodes, {result.links.length} links drawn
          </Tag>
        </div>
      ) : (
        !activity && <div className="status hint">Run a query to see its answer.</div>
      )}
      {result?.warnings.map((warning, i) => (
        <Callout key={i} intent={Intent.WARNING} icon="warning-sign" compact>{warning.message}</Callout>
      ))}
      {activity?.kind === "search" && (
        <div className="status">
          <Tag minimal intent={Intent.SUCCESS} icon="search-around">
            {activity.run.label}
          </Tag>
          <Tag minimal intent={activity.run.count > SEARCH_AROUND_LIMIT ? Intent.WARNING : Intent.NONE}>
            {runSummary(activity.run)}
          </Tag>
          {activity.run.engineMicros !== null && <Tag minimal>engine {activity.run.engineMicros} µs</Tag>}
          <RunQuery run={activity.run} />
        </div>
      )}
      {activity?.kind === "note" && <div className="status hint">{activity.text}</div>}
    </div>
  );
}

export function App() {
  const [query, setQuery] = useState(EXAMPLES[5].query);
  const [params, setParams] = useState("{}");
  const [running, setRunning] = useState(false);
  const [schema, setSchema] = useState<Schema | null>(null);
  const [result, setResult] = useState<QueryResult | null>(null);
  const [parsed, setParsed] = useState<ParsedQuery | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [canvas, setCanvas] = useState<Canvas>(EMPTY_CANVAS);
  const [replaceId, setReplaceId] = useState(0);
  const [mergeId, setMergeId] = useState(0);
  const [newIds, setNewIds] = useState(new Set<string>());
  const [properties, setProperties] = useState(new Map<string, Properties>());
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [activity, setActivity] = useState<Activity | null>(null);
  const [history, setHistory] = useState<SearchAroundRun[]>([]);

  // Menus keep the handlers they were opened with, so handlers read the canvas from here.
  const canvasRef = useRef(canvas);
  canvasRef.current = canvas;

  useEffect(() => {
    fetchSchema().then(setSchema, (failure: Error) => setError(`couldn't load the schema: ${failure.message}`));
  }, []);

  useEffect(() => {
    if (newIds.size === 0) return;
    const timer = setTimeout(() => setNewIds(new Set()), NEW_HIGHLIGHT_MS);
    return () => clearTimeout(timer);
  }, [newIds]);

  async function run(inspect = false) {
    setRunning(true);

    try {
      const values = parseParams(params);
      if (inspect) {
        setParsed(await analyzeQuery(query, values));
        setResult(null);
        setError(null);
        setActivity(null);
        setSelectedId(null);
        setCanvas(EMPTY_CANVAS);
        return;
      }

      const answer = await runQuery(query, values);

      setParsed(null);
      setResult(answer);
      setCanvas(canvasFromResult(answer));
      setProperties(answer.properties);
      setError(null);
      setActivity(null);
      setReplaceId((id) => id + 1);
      setSelectedId((id) => (answer.nodes.some((node) => node.id === id) ? id : null));
    } catch (failure) {
      setParsed(null);
      setResult(null);
      setCanvas(EMPTY_CANVAS);
      setSelectedId(null);
      setError((failure as Error).message);
    } finally {
      setRunning(false);
    }
  }

  async function searchAround(node: ResultNode, step: Step) {
    hideContextMenu();
    setRunning(true);

    try {
      const searchQuery = searchAroundQuery(node, step, schema!, false);
      const answer = await runQuery(searchQuery.query, searchQuery.params);
      const label = `${stepLabel(step)} from ${node.key}`;
      const merged = mergeIntoCanvas(canvasRef.current, answer, `search around: ${label}`);
      const addedNodes = merged.canvas.nodes.filter((candidate) => merged.addedIds.includes(candidate.id));

      const searchRun: SearchAroundRun = {
        label,
        ...searchQuery,
        count: answer.count,
        added: addedNodes.filter((added) => added.role === "match").length,
        addedOnTheWay: addedNodes.filter((added) => added.role === "via").length,
        engineMicros: answer.engineMicros,
      };

      setCanvas(merged.canvas);
      setProperties((previous) => new Map([...previous, ...answer.properties]));
      setNewIds(new Set(merged.addedIds));
      setMergeId((id) => id + 1);
      setHistory((previous) => [searchRun, ...previous]);
      setActivity({ kind: "search", run: searchRun });
      setError(null);
    } catch (failure) {
      setError((failure as Error).message);
    } finally {
      setRunning(false);
    }
  }

  function showProperties(node: ResultNode) {
    hideContextMenu();
    setSelectedId(node.id);
  }

  function remove(node: ResultNode) {
    hideContextMenu();
    setCanvas(removeFromCanvas(canvasRef.current, node.id));
    setSelectedId((id) => (id === node.id ? null : id));
    setActivity({ kind: "note", text: `Removed ${node.type} ${node.key} from the graph (the database is unchanged).` });
  }

  function clear() {
    hideContextMenu();
    setCanvas(EMPTY_CANVAS);
    setResult(null);
    setSelectedId(null);
    setError(null);
    setParsed(null);
    setActivity({ kind: "note", text: "Graph cleared. Run a query to start again." });
  }

  function nodeMenu(node: CanvasNode) {
    if (!schema) {
      return (
        <Menu>
          <MenuItem disabled text="the schema isn't loaded" />
        </Menu>
      );
    }

    return (
      <NodeMenu
        node={node}
        schema={schema}
        onSearchAround={searchAround}
        onShowProperties={showProperties}
        onRemove={remove}
      />
    );
  }

  function openNodeMenu(node: CanvasNode, event: MouseEvent) {
    showContextMenu({ content: nodeMenu(node), targetOffset: { left: event.clientX, top: event.clientY }, isDarkTheme: true });
  }

  function openPaneMenu(event: { clientX: number; clientY: number }) {
    const content = (
      <Menu>
        <MenuItem icon="graph-remove" text="Clear graph" onClick={clear} />
      </Menu>
    );

    showContextMenu({ content, targetOffset: { left: event.clientX, top: event.clientY }, isDarkTheme: true });
  }

  const colours = useMemo(() => typeColours(schema), [schema]);
  const selected = canvas.nodes.find((node) => node.id === selectedId) ?? null;
  const tableOnly = result && result.rows.length > 0 && result.nodes.length === 0;
  const byId = useMemo(() => new Map(canvas.nodes.map((node) => [node.id, node])), [canvas]);
  // One node per row keeps the property table and context menu in actual RETURN order.
  const nodeRows = result?.columns.length === 1 && result.rows.every(([cell]) =>
    cell && typeof cell === "object" && "id" in cell
  ) ? result.rows.flatMap(([cell]) => byId.get((cell as ResultNode).id) ?? []) : null;

  return (
    <div className="app">
      <header className="top">
        <QueryEditor
          query={query}
          params={params}
          running={running}
          onQueryChange={setQuery}
          onParamsChange={setParams}
          onRun={() => run()}
          onAnalyze={() => run(true)}
          onClear={parsed || result || canvas.nodes.length > 0 ? clear : null}
        />
        <Status result={result} parsed={parsed} activity={activity} error={error} />
      </header>
      <main className="main">
        <section className={tableOnly ? "results-area table-only" : "results-area"}>
          {parsed ? (
            <ParsedView parsed={parsed} />
          ) : (
            <>
              <div className="graph">
                {canvas.nodes.length > 0 ? (
                  <GraphView
                    canvas={canvas}
                    colours={colours}
                    replaceId={replaceId}
                    mergeId={mergeId}
                    selectedId={selectedId}
                    newIds={newIds}
                    onSelect={setSelectedId}
                    onNodeMenu={openNodeMenu}
                    onPaneMenu={openPaneMenu}
                  />
                ) : (
                  <NonIdealState
                    icon="graph"
                    title={result ? "No rows returned" : error ? "The query failed" : "Nothing on the graph"}
                    description={result ? "Check the pattern, filters and page bounds." : "Run a query."}
                  />
                )}
              </div>
              <div className="table">
                <ResultsTable
                  rows={canvas.expanded ? canvas.nodes : nodeRows ?? canvasRows(canvas)}
                  projection={canvas.expanded || nodeRows?.length ? null : result}
                  expanded={canvas.expanded}
                  replaceId={replaceId}
                  properties={properties}
                  schema={schema}
                  selectedId={selectedId}
                  onSelect={setSelectedId}
                  rowMenu={nodeMenu}
                />
              </div>
            </>
          )}
        </section>
        <aside className="side">
          <PropertiesPanel node={selected} schema={schema} colours={colours} />
          <SearchHistory runs={history} />
        </aside>
      </main>
    </div>
  );
}
