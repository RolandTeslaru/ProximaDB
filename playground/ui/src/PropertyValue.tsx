import type { PropertyKind } from "./api";

/** Render the schema's boolean and null values consistently in the table and properties panel. */
export function PropertyValue({ value, kind }: { value: string | null | undefined; kind?: PropertyKind }) {
  if (value === undefined) return null;
  if (value === null) return <span className="null">null</span>;
  if (kind === "boolean") return <>{value.toLowerCase()}</>;
  return <>{value}</>;
}
