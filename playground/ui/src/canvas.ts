// What the graph view shows. A query from the editor replaces it; Search Around merges into it.

import type { QueryResult, ResultLink, ResultNode } from "./api";
import { resultRows, type DrawnGraph } from "./result";

export interface CanvasNode extends ResultNode {
  /** How the node got here: null for the editor's query, else e.g. "search around: FOLLOWS ← from ana". */
  addedBy: string | null;
}

export interface Canvas extends DrawnGraph<CanvasNode> {
  /** Set once Search Around has added to the query's answer; the table then lists every node. */
  expanded: boolean;
}

export const EMPTY_CANVAS: Canvas = { nodes: [], links: [], expanded: false };

/** Links are identified by type, endpoints and occurrence for parallel links. */
export function linkId(link: ResultLink): string {
  return `${link.type}:${link.from}->${link.to}:${link.occurrence}`;
}

export function canvasFromResult(result: QueryResult): Canvas {
  const nodes = result.nodes.map((node) => ({ ...node, addedBy: null }));
  return { nodes, links: result.links, path_length: result.path_length, expanded: false };
}

/** Adds the answer's nodes and links that aren't on the canvas yet; returns the canvas and the new node ids. */
export function mergeIntoCanvas(canvas: Canvas, result: QueryResult, addedBy: string) {
  const nodeIds = new Set(canvas.nodes.map((node) => node.id));
  const linkIds = new Set(canvas.links.map(linkId));
  const nodes = [...canvas.nodes];
  const links = [...canvas.links];
  const addedIds: string[] = [];

  for (const node of result.nodes) {
    if (nodeIds.has(node.id)) continue;
    nodeIds.add(node.id);
    nodes.push({ ...node, addedBy });
    addedIds.push(node.id);
  }

  for (const link of result.links) {
    if (linkIds.has(linkId(link))) continue;
    linkIds.add(linkId(link));
    links.push(link);
  }

  const merged: Canvas = { nodes, links, path_length: canvas.path_length, expanded: true };
  return { canvas: merged, addedIds };
}

/** Takes a node and its links off the canvas; the database is untouched. */
export function removeFromCanvas(canvas: Canvas, nodeId: string): Canvas {
  const nodes = canvas.nodes.filter((node) => node.id !== nodeId);
  const links = canvas.links.filter((link) => link.from !== nodeId && link.to !== nodeId);

  return { ...canvas, nodes, links };
}

/** The table's rows: the query's rows rule until Search Around has run, then every node on the canvas. */
export function canvasRows(canvas: Canvas): CanvasNode[] {
  return canvas.expanded ? canvas.nodes : resultRows(canvas);
}
