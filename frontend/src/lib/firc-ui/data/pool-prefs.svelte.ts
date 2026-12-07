import { persistedState } from "../utils/persisted-state.svelte";

export const poolPrefs = persistedState("pool_strip", { strip: true, graph: true, open: false });
