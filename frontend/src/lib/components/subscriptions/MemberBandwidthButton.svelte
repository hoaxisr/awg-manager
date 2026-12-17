<script lang="ts">
	import { PingButton } from '$lib/components/ui';
	import { DEFAULT_BANDWIDTH_MIN_KBPS } from '$lib/constants/subscription';
	import { m } from '$lib/i18n';
	import {
		bandwidthCheck, bandwidthSamples, bandwidthSupported, checkBandwidth, formatBandwidth, sampleAge
	} from '$lib/stores/memberBandwidth.svelte';

	let { tag, name, minKbps = DEFAULT_BANDWIDTH_MIN_KBPS }: {
		tag: string;
		name: string;
		minKbps?: number;
	} = $props();

	const sample = $derived(bandwidthSamples.get(tag));
	const rate = $derived(sample && 'kbps' in sample ? sample.kbps : undefined);
	const label = $derived.by(() => {
		if (rate !== undefined) return formatBandwidth(rate);
		if (sample && 'error' in sample) return sample.error === 'timeout' ? m.subscriptions_bandwidth_timeout_short() : m.subscriptions_bandwidth_failed_short();
		return m.subscriptions_bandwidth_speed();
	});
	const state = $derived.by(() => {
		if (rate !== undefined) return rate >= minKbps ? 'ok' : 'slow';
		return sample ? 'fail' : 'unknown';
	});
	const action = $derived(m.subscriptions_bandwidth_check_member({ name }));
	const hint = $derived.by(() => {
		if (!sample) return action;
		const detail = rate === undefined
			? m.subscriptions_bandwidth_failed()
			: m.subscriptions_bandwidth_threshold({ rate, threshold: minKbps });
		return `${detail} · ${sampleAge(sample)}`;
	});
</script>

{#if $bandwidthSupported}
	<PingButton
		{label}
		{state}
		size="mid"
		forceBorder
		refreshIcon={rate !== undefined}
		disabled={!!bandwidthCheck.tag}
		checking={bandwidthCheck.tag === tag}
		title={hint}
		ariaLabel={sample ? `${action} — ${label}. ${hint}` : action}
		onclick={(event) => {
			event.stopPropagation();
			void checkBandwidth([tag]);
		}}
	/>
{/if}
