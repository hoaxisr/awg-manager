import { derived, readable, writable } from 'svelte/store';
import { fircStatus, fircStatusError } from '$lib/stores/firc';
import { singboxStatus } from '$lib/stores/singbox';
import { subscriptionsStore } from '$lib/stores/subscriptions';
import { tunnels } from '$lib/stores/tunnels';
import { autolistStatus } from '$lib/stores/autolist';
import type { PollingStore } from '$lib/stores/polling';

function cached<T>(source: PollingStore<T>) {
	return source.cached
		? derived(source.cached, (s) => (s.status === 'fresh' ? s.data : null))
		: readable<T | null>(null);
}

export const serverIndicators = writable<Record<string, boolean | undefined>>({});

export const indicators = derived(
	[
		fircStatus,
		fircStatusError,
		cached(tunnels),
		cached(subscriptionsStore),
		cached(singboxStatus),
		cached(autolistStatus),
		serverIndicators,
	],
	([f, err, t, s, b, a, servers]): Record<string, string | boolean | undefined> => ({
		...servers,
		firc: !err && f?.state === 'ready' ? f.running : undefined,
		singbox: b?.installed ? b.running : undefined,
		tunnels: t ? t.tunnels.filter((x) => x.status === 'running').length + '/' + t.tunnels.length : undefined,
		subscriptions: s?.length.toString(),
		autolist: a?.waitingCandidates ? String(a.waitingCandidates) : undefined,
	}),
);
