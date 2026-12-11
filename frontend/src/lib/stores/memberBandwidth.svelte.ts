import { derived } from 'svelte/store';
import { createSubscriber, SvelteMap } from 'svelte/reactivity';
import { api } from '$lib/api/client';
import { BandwidthBusyError } from '$lib/api/clientSingbox';
import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import { singboxStatus } from '$lib/stores/singbox';
import { errorMessage } from '$lib/utils/errorMessage';
import { formatBitRate, formatRelativeTime } from '$lib/utils/format';

export type BandwidthSample = ({ kbps: number } | { error: 'failed' | 'timeout' }) & { at: number };

export const bandwidthSamples = new SvelteMap<string, BandwidthSample>();
export const bandwidthCheck = $state({ tag: '', done: 0, total: 0 });
let controller: AbortController | null = null;

/** Manual checks need the `bandwidth-test-v1` route of awgm-box. */
export const bandwidthSupported = derived(
	singboxStatus,
	($status) => $status.data?.capabilities?.includes('bandwidth-test-v1') ?? false
);

/** Busy engine (an automatic round holds the probe): pause, then retry the same tag. */
export const BUSY_RETRY_DELAY_MS = 4000;
export const BUSY_ATTEMPTS = 5;

export function bandwidthKbps(tag: string): number | undefined {
	const sample = bandwidthSamples.get(tag);
	return sample && 'kbps' in sample ? sample.kbps : undefined;
}

export function formatBandwidth(kbps: number): string {
	return formatBitRate((kbps * 1000) / 8);
}

// One shared ticker refreshes the shown ages while any of them is on screen.
const subscribeToClock = createSubscriber((update) => {
	const id = setInterval(update, 30_000);
	return () => clearInterval(id);
});

export function sampleAge(sample: BandwidthSample): string {
	subscribeToClock();
	return formatRelativeTime(new Date(sample.at));
}

export function stopBandwidthChecks() {
	controller?.abort();
}

function pause(ms: number, signal: AbortSignal): Promise<void> {
	return new Promise((resolve) => {
		const id = setTimeout(done, ms);
		signal.addEventListener('abort', done, { once: true });
		function done() {
			clearTimeout(id);
			signal.removeEventListener('abort', done);
			resolve();
		}
	});
}

/** null — the server did not deliver the sample; 'busy' — the engine stayed busy on every attempt. */
async function probe(tag: string, signal: AbortSignal): Promise<number | null | 'timeout' | 'busy'> {
	for (let attempt = 1; ; attempt++) {
		try {
			return await api.singboxCheckBandwidth(tag, signal);
		} catch (error) {
			if (!(error instanceof BandwidthBusyError) || signal.aborted) throw error;
			if (attempt >= BUSY_ATTEMPTS) return 'busy';
			await pause(BUSY_RETRY_DELAY_MS, signal);
			if (signal.aborted) throw error;
		}
	}
}

/** Probe in sequence so that two downloads never compete for the same link. */
export async function checkBandwidth(tags: string[]) {
	if (controller || !tags.length) return;
	const run = new AbortController();
	controller = run;
	bandwidthCheck.done = 0;
	bandwidthCheck.total = tags.length;
	let skipped = 0;
	try {
		for (const tag of tags) {
			if (run.signal.aborted) break;
			bandwidthCheck.tag = tag;
			const result = await probe(tag, run.signal);
			if (run.signal.aborted) break;
			if (result === 'busy') skipped++;
			else if (typeof result === 'number') bandwidthSamples.set(tag, { kbps: result, at: Date.now() });
			else bandwidthSamples.set(tag, { error: result ?? 'failed', at: Date.now() });
			bandwidthCheck.done++;
		}
		if (skipped) notifications.error(m.subscriptions_bandwidth_busy());
	} catch (error) {
		if (!run.signal.aborted) notifications.error(errorMessage(error, m.subscriptions_bandwidth_failed()));
	} finally {
		controller = null;
		bandwidthCheck.tag = '';
		bandwidthCheck.total = 0;
	}
}
