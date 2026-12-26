/**
 * saveStatus — polling store for GET /api/ndms/save-status.
 *
 * Mirrors the former save:status SSE event one-for-one. SaveCoordinator
 * now publishes a `resource:invalidated` hint with Resource="saveStatus"
 * on every state transition — the store registry calls `.invalidate()`
 * which triggers an immediate refetch while a subscriber is active.
 */
import { api } from '$lib/api/client';
import { createPollingStore, type PollingStore } from './polling';
import { registerStore } from './storeRegistry';

export interface SaveStatus {
	/** "idle" | "pending" | "saving" | "error" | "failed". */
	state: string;
	lastError?: string;
	lastSaveAt?: string;
	pendingCount: number;
}

export const saveStatus: PollingStore<SaveStatus> = createPollingStore<SaveStatus>(
	() => api.getSaveStatus(),
	{
		staleTime: 30_000,
	},
);

registerStore('saveStatus', saveStatus);
