import type { DesyncGroup, DesyncKey } from "../../types";

export function strategyLabel(id: string, t: (key: string) => string): string {
  if (id === "none") return t("none");
  const at = id.indexOf(":");
  const kind = id.slice(0, at);
  const rest = id.slice(at + 1);
  if (kind === "user") return rest;
  const word =
    kind === "golden"
      ? t("Golden #{n}")
      : kind === "silver"
        ? t("Silver #{n}")
        : kind === "quic"
          ? t("QUIC #{n}")
          : "";
  return at > 0 && word ? word.replace("{n}", rest) : id;
}

export function rowVerdict(row: DesyncKey, t: (key: string) => string): string {
  if (row.via === "fallback") {
    return row.learning ? t("learning, via fallback") : t("no strategy");
  }
  if (row.closed) return t("closed, via TCP");
  if (row.wins === 0) return t("did not open");
  return strategyLabel(row.strategy, t);
}

export function groupedRows(groups: DesyncGroup[], rows: DesyncKey[]) {
  const matched = new Set(groups.flatMap((group) => group.keys));
  const result = groups.map((group) => {
    const keys = new Set(group.keys);
    return { id: group.id, name: group.name, rows: rows.filter((row) => keys.has(row.key)) };
  });
  const other = rows.filter((row) => !matched.has(row.key));
  if (other.length) result.push({ id: "", name: "", rows: other });
  return result;
}
