import { Callout, Card, H5, HTMLTable, NonIdealState, Spinner, Tag } from "@blueprintjs/core";
import { useEffect, useState } from "react";
import { fetchProperties, type Properties, type ResultNode, type Schema } from "./api";
import { colourOf, propertyKind, type TypeColours } from "./nodeTypes";
import { PropertyValue } from "./PropertyValue";

type Loaded = { state: "loading" } | { state: "done"; properties: Properties } | { state: "failed"; message: string };

interface Props {
  node: ResultNode | null;
  schema: Schema | null;
  colours: TypeColours;
}

/**
 * Shows the selected node, re-reading its properties on every selection so live edits show up. Each property
 * shows its kind from the server's schema, which says how to write it in a WHERE (`b.premium = true`, `b.age > 40`).
 */
export function PropertiesPanel({ node, schema, colours }: Props) {
  const [loaded, setLoaded] = useState<Loaded>({ state: "loading" });

  useEffect(() => {
    if (!node) return;

    let current = true;
    setLoaded({ state: "loading" });

    fetchProperties(node.type, node.key).then(
      (properties) => current && setLoaded({ state: "done", properties }),
      (error: Error) => current && setLoaded({ state: "failed", message: error.message }),
    );

    return () => {
      current = false;
    };
  }, [node]);

  if (!node) {
    return (
      <div className="empty-selection">
        <NonIdealState icon="select" title="No node selected" description="Click a node or a table row." />
      </div>
    );
  }

  return (
    <Card className="properties" compact>
      <H5>
        <span className="mono">{node.key}</span>{" "}
        <Tag minimal icon={<span className="swatch" style={{ background: colourOf(colours, node.type) }} />}>
          {node.type}
        </Tag>
      </H5>
      <HTMLTable compact className="properties-table">
        <tbody>
          <tr>
            <th>type</th>
            <td>{node.type}</td>
          </tr>
          <tr>
            <th>key</th>
            <td className="mono">{node.key}</td>
          </tr>
          <tr>
            <th>role</th>
            <td>{node.role}</td>
          </tr>
          {loaded.state === "done" &&
            Object.entries(loaded.properties).map(([name, value]) => {
              const kind = propertyKind(schema, node.type, name);

              return (
                <tr key={name}>
                  <th>{name}</th>
                  <td className="mono">
                    <PropertyValue value={value} kind={kind} />
                    {kind && <span className="kind"> {kind}</span>}
                  </td>
                </tr>
              );
            })}
        </tbody>
      </HTMLTable>
      {loaded.state === "loading" && <Spinner size={20} />}
      {loaded.state === "failed" && <Callout intent="danger">{loaded.message}</Callout>}
    </Card>
  );
}
