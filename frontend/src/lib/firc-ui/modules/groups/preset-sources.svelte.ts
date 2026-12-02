import { persistedState } from "../../utils/persisted-state.svelte";

import type { PresetChoices, PresetProvider } from "./list-catalog";

const stored = persistedState<PresetChoices>("preset_sources", {});

export function presetChoices(): PresetChoices {
  const c = stored.current;
  return c !== null && typeof c === "object" && !Array.isArray(c) ? c : {};
}

export function setProviderOn(p: PresetProvider, on: boolean) {
  stored.current = { ...presetChoices(), [p.id]: on };
}
