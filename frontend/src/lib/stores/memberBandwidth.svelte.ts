import { SvelteMap } from 'svelte/reactivity';
import { api } from '$lib/api/client';
import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import { errorMessage } from '$lib/utils/errorMessage';

export type BandwidthSample = { kbps: number } | { error: true };

export const bandwidthSamples = new SvelteMap<string, BandwidthSample>();
export const bandwidthCheck = $state({ tag: '', done: 0, total: 0 });
let controller: AbortController | null = null;

export function stopBandwidthChecks() {
	controller?.abort();
}

/** Probe in sequence so that two downloads never compete for the same link. */
export async function checkBandwidth(tags: string[]) {
	if (controller || !tags.length) return;
	const run = new AbortController();
	controller = run;
	bandwidthCheck.done = 0;
	bandwidthCheck.total = tags.length;
	try {
		for (const tag of tags) {
			if (run.signal.aborted) break;
			bandwidthCheck.tag = tag;
			const kbps = await api.singboxCheckBandwidth(tag, run.signal);
			if (run.signal.aborted) break;
			bandwidthSamples.set(tag, kbps === null ? { error: true } : { kbps });
			bandwidthCheck.done++;
		}
	} catch (error) {
		if (!run.signal.aborted) notifications.error(errorMessage(error, m.bandwidth_failed()));
	} finally {
		controller = null;
		bandwidthCheck.tag = '';
		bandwidthCheck.total = 0;
	}
}
