export type SaveBlocker = "rules" | "list-url" | "list-sync";

export function saveBlocker(state: {
  invalidRules: number;
  validListUrls: boolean;
  listSyncing: boolean;
}): SaveBlocker | null {
  if (state.invalidRules > 0) return "rules";
  if (!state.validListUrls) return "list-url";
  if (state.listSyncing) return "list-sync";
  return null;
}

export function saveBlockerText(blocker: SaveBlocker | null, t: (key: string) => string) {
  if (blocker === "rules") return t("Some rules are empty or invalid");
  if (blocker === "list-url") return t("A list address is invalid or repeated");
  if (blocker === "list-sync") return t("A list with edited rules is still syncing");
  return undefined;
}
