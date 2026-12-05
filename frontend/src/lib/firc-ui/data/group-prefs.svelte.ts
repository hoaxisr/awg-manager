import { persistedState } from "../utils/persisted-state.svelte";

export const groupPrefs = persistedState("groups_view", { compact: false });
