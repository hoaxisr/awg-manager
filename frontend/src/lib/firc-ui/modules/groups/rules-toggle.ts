export type RulesEnableState = "on" | "off" | "mixed" | "none";

export function rulesEnableState(rules: readonly { enable: boolean }[]): RulesEnableState {
  if (!rules.length) return "none";
  let on = 0;
  for (const rule of rules) if (rule.enable) on++;
  if (on === 0) return "off";
  if (on === rules.length) return "on";
  return "mixed";
}

export function nextRulesEnable(state: RulesEnableState): boolean {
  return state !== "on";
}
