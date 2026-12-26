import type { CheckState } from "./iface-list";

const SUGGESTIONS_MAX = 20;

export function checkSuggestions(
  rules: readonly { type: string; rule: string; enable: boolean }[] | undefined,
): string[] {
  const out: string[] = [];
  for (const r of rules ?? []) {
    if (!r.enable || (r.type !== "domain" && r.type !== "namespace")) continue;
    if (!/^[A-Za-z0-9._-]+$/.test(r.rule)) continue;
    const url = `https://${r.rule}/`;
    if (!out.includes(url)) out.push(url);
    if (out.length === SUGGESTIONS_MAX) break;
  }
  return out;
}

export type CheckBadge = { text: string; tone: "red" | "grey"; title: string };

export function checkBadge(
  state: CheckState | undefined,
  t: (key: string) => string,
): CheckBadge | null {
  if (state === "blocked") {
    return { text: t("Closed"), tone: "red", title: t("Blocked through this interface") };
  }
  if (state === "unknown") return { text: "?", tone: "grey", title: "" };
  if (state === "unchecked") return { text: "—", tone: "grey", title: t("Not checked") };
  return null;
}
