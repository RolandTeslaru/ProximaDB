import { Button, Menu, MenuItem, PopoverNext, TextArea } from "@blueprintjs/core";
import type { KeyboardEvent } from "react";
import { EXAMPLES, type Example } from "./examples";

interface Props {
  query: string;
  params: string;
  running: boolean;
  onQueryChange: (query: string) => void;
  onParamsChange: (params: string) => void;
  onRun: () => void;
  onAnalyze: () => void;
  /** Empties the graph; disabled when there is nothing on it. */
  onClear: (() => void) | null;
}

export function QueryEditor({ query, params, running, onQueryChange, onParamsChange, onRun, onAnalyze, onClear }: Props) {
  function runOnModEnter(event: KeyboardEvent) {
    if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
      event.preventDefault();
      onRun();
    }
  }

  function load(example: Example) {
    onQueryChange(example.query);
    onParamsChange(JSON.stringify(example.params ?? {}));
  }

  const examples = (
    <Menu>
      {EXAMPLES.map((example) => (
        <MenuItem
          key={example.query}
          text={example.title}
          label={example.params ? "params" : undefined}
          onClick={() => load(example)}
        />
      ))}
    </Menu>
  );

  return (
    <div className="editor">
      <div className="editor-inputs">
        <label className="field query-field">
          <span className="field-label">Query</span>
          <TextArea
            className="mono"
            value={query}
            onChange={(event) => onQueryChange(event.target.value)}
            onKeyDown={runOnModEnter}
            spellCheck={false}
            fill
          />
        </label>
        <label className="field params-field">
          <span className="field-label">Parameters (JSON)</span>
          <TextArea
            className="mono"
            value={params}
            onChange={(event) => onParamsChange(event.target.value)}
            onKeyDown={runOnModEnter}
            spellCheck={false}
            fill
          />
        </label>
      </div>
      <div className="editor-actions">
        <Button intent="primary" icon="play" text="Run" loading={running} onClick={onRun} />
        <Button icon="code" text="Inspect" disabled={running} onClick={onAnalyze} />
        <PopoverNext content={examples} placement="bottom-start">
          <Button icon="properties" endIcon="caret-down" text="Examples" />
        </PopoverNext>
        <Button icon="graph-remove" text="Clear graph" disabled={!onClear} onClick={onClear ?? undefined} />
        <span className="hint">Cmd/Ctrl + Enter to run. Right-click a node to Search Around.</span>
      </div>
    </div>
  );
}
