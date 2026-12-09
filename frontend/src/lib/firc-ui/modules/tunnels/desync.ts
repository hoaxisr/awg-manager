import type { DesyncGroup, DesyncKey } from "../../types";

export function strategyLabel(id: number, t: (key: string) => string, proto = "tcp"): string {
  if (id === 0) return t("none");
  const quic = proto === "quic";
  return t(quic ? "QUIC #{n}" : "Golden #{n}").replace("{n}", String(id));
}

export function rowVerdict(row: DesyncKey, t: (key: string) => string): string {
  if (row.via === "fallback") {
    return row.learning ? t("learning, via fallback") : t("no strategy");
  }
  if (row.closed) return t("closed, via TCP");
  if (row.wins === 0) return t("did not open");
  return strategyLabel(row.id, t, row.proto);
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
