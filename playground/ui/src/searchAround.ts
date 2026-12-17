// Search Around: from one node, follow one link type in one direction (or every link, one step) and add what's
// found to the canvas. Names in the GQL come from the server's /schema; the node's key is always a parameter.

import type { ResultNode, Schema } from "./api";

/** Neighbours drawn per Search Around; the count still covers all of them. */
export const SEARCH_AROUND_LIMIT = 50;

export interface Step {
  /** The link types to follow, or null for any link. Two names with `hops: 2` cross an object type. */
  linkTypes: string[] | null;
  hops: 1 | 2;
  direction: "out" | "in" | "both";
  /** The node type at the other end, or null when it can be any. */
  otherType: string | null;
  /** The object type crossed by a two-step link, e.g. Purchase for BOUGHT. */
  through?: string;
  /** The object-backed link type's own name, e.g. BOUGHT, for the label. */
  name?: string;
}

export const ALL_LINKS: Step = { linkTypes: null, hops: 1, direction: "both", otherType: null };

/**
 * Every link type and direction that starts or ends at this node type. A link type between one type, like
 * FOLLOWS, gives both directions; an object-backed link type, like BOUGHT, gives its halves and, at its ends,
 * the two-step link through the object type.
 */
export function stepsFor(nodeType: string, schema: Schema): Step[] {
  const steps: Step[] = [];

  for (const linkType of schema.linkTypes) {
    if (linkType.fromType === nodeType) {
      steps.push({ linkTypes: [linkType.name], hops: 1, direction: "out", otherType: linkType.toType });
    }

    if (linkType.toType === nodeType) {
      steps.push({ linkTypes: [linkType.name], hops: 1, direction: "in", otherType: linkType.fromType });
    }
  }

  for (const link of schema.throughLinks) {
    const halves = [`${link.name}.a`, `${link.name}.b`];
    const twoSteps = { linkTypes: halves, hops: 2 as const, through: link.through, name: link.name };

    if (link.fromType === nodeType) {
      steps.push({ ...twoSteps, direction: "out", otherType: link.toType });
    }

    if (link.toType === nodeType) {
      steps.push({ ...twoSteps, direction: "in", otherType: link.fromType });
    }
  }

  return steps;
}

/** E.g. "FOLLOWS → User", "LIVES_IN ← User", "BOUGHT → Product (through Purchase)", "all links". */
export function stepLabel(step: Step): string {
  if (step.linkTypes === null) return "all links";

  const arrow = step.direction === "out" ? "→" : "←";
  const name = step.name ?? step.linkTypes[0];
  const through = step.through ? ` (through ${step.through})` : "";

  return `${name} ${arrow} ${step.otherType}${through}`;
}

/** Whether a walk can come back to the start: links between one type, or any link. */
function canReturnToStart(node: ResultNode, step: Step): boolean {
  return step.otherType === null || step.otherType === node.type;
}

/** A link type's name as GQL needs it: backquoted when it has a dot, like `BOUGHT.a`, which is otherwise a property. */
function label(name: string): string {
  return name.includes(".") ? `\`${name}\`` : name;
}

function pattern(step: Step): string {
  const repeat = step.hops === 2 ? "{2}" : "";
  const link = step.linkTypes === null ? "[]" : `[:${step.linkTypes.map(label).join("|")}]`;
  const end = step.otherType === null ? "(b)" : `(b:${step.otherType})`;

  if (step.direction === "out") return `-${link}->${repeat}${end}`;
  if (step.direction === "in") return `<-${link}-${repeat}${end}`;
  return `-${link}-${repeat}${end}`;
}

/** The GQL and parameters for one Search Around; `count` asks only for how many neighbours there are. */
export function searchAroundQuery(node: ResultNode, step: Step, schema: Schema, count: boolean) {
  const { primaryKey, primaryKeyKind } = schema.nodeTypes.find((t) => t.name === node.type)!;
  const key = primaryKeyKind === "long" ? Number(node.key) : node.key;
  // An Int64 beyond JS precision must reach the lexer as its exact decimal digits.
  const literal = typeof key === "number" && !Number.isSafeInteger(key) && /^-?\d+$/.test(node.key);
  const where = canReturnToStart(node, step) ? " WHERE b <> a" : "";
  const returned = count ? "count(DISTINCT b)" : `DISTINCT b ORDER BY b LIMIT ${SEARCH_AROUND_LIMIT}`;

  return {
    query: `MATCH (a:${node.type} {${primaryKey}: ${literal ? node.key : "$key"}})${pattern(step)}${where} RETURN ${returned}`,
    params: literal ? {} : { key },
  };
}
