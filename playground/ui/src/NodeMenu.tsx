// The right-click menu on a node. It counts each Search Around's neighbours with a count query when it opens.

import { Menu, MenuDivider, MenuItem, Spinner, type IconName } from "@blueprintjs/core";
import { useEffect, useState } from "react";
import { runQuery, type ResultNode, type Schema } from "./api";
import { ALL_LINKS, searchAroundQuery, stepLabel, stepsFor, type Step } from "./searchAround";

export interface NodeActions {
  onSearchAround: (node: ResultNode, step: Step) => void;
  onShowProperties: (node: ResultNode) => void;
  onRemove: (node: ResultNode) => void;
}

interface Props extends NodeActions {
  node: ResultNode;
  schema: Schema;
}

/** Neighbour count per step label; a missing entry is still loading, null means the count query failed. */
function useCounts(node: ResultNode, steps: Step[], schema: Schema) {
  const [counts, setCounts] = useState(new Map<string, number | null>());

  useEffect(() => {
    for (const step of steps) {
      const { query, params } = searchAroundQuery(node, step, schema, true);

      runQuery(query, params).then(
        (result) => setCounts((previous) => new Map(previous).set(stepLabel(step), Number(result.rows[0][0]))),
        () => setCounts((previous) => new Map(previous).set(stepLabel(step), null)),
      );
    }
    // Counted once, when the menu opens.
  }, []);

  return counts;
}

function CountLabel({ count }: { count: number | null | undefined }) {
  if (count === undefined) return <Spinner size={12} />;
  if (count === null) return <>?</>;
  return <>{count.toLocaleString()}</>;
}

export function NodeMenu({ node, schema, onSearchAround, onShowProperties, onRemove }: Props) {
  const steps = stepsFor(node.type, schema);
  const counts = useCounts(node, [...steps, ALL_LINKS], schema);

  function stepItem(step: Step, text: string, icon?: IconName) {
    const count = counts.get(stepLabel(step));

    return (
      <MenuItem
        key={stepLabel(step)}
        icon={icon}
        text={text}
        labelElement={<CountLabel count={count} />}
        disabled={count === 0}
        onClick={() => onSearchAround(node, step)}
      />
    );
  }

  return (
    <Menu>
      <MenuDivider title={`${node.type} ${node.key}`} />
      <MenuItem icon="search-around" text="Search Around" disabled={steps.length === 0}>
        {steps.filter((step) => step.hops === 1).map((step) => stepItem(step, stepLabel(step)))}
        {steps.some((step) => step.hops === 2) && <MenuDivider title="Two steps" />}
        {steps.filter((step) => step.hops === 2).map((step) => stepItem(step, stepLabel(step)))}
      </MenuItem>
      {stepItem(ALL_LINKS, "All links", "graph")}
      <MenuDivider />
      <MenuItem icon="properties" text="Show properties" onClick={() => onShowProperties(node)} />
      <MenuItem icon="graph-remove" text="Remove from graph" onClick={() => onRemove(node)} />
    </Menu>
  );
}
