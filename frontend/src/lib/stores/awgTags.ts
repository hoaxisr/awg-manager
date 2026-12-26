/**
 * awgTags — cold-tier polling store for the AWG outbound tag catalog.
 *
 * Used by `singboxRouter.options` derived store to compose the unified
 * outbound dropdown groups (AWG managed + system) consumed by every
 * sing-box router sub-tab and the routing wizard.
 *
 * No SSE invalidation: there's no ResourceKey for AWG tags — adding
 * one requires backend coordination. Перечитывается при новой подписке после
 * staleTime.
 */
import { createPollingStore, type PollingStore } from './polling';
import { api } from '$lib/api/client';
import type { AWGTagInfo } from '$lib/types';

async function fetchAWGTags(): Promise<AWGTagInfo[]> {
	return api.getAWGTags();
}

export const awgTags: PollingStore<AWGTagInfo[]> = createPollingStore<AWGTagInfo[]>(
	fetchAWGTags,
	{ staleTime: 30_000 },
);
