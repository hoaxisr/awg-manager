<script lang="ts">
	import { Download } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { Button } from '$lib/components/ui';
	import {
		bandwidthCheck,
		bandwidthSamples,
		bandwidthSupported,
		checkBandwidth,
		sampleAge
	} from '$lib/stores/memberBandwidth.svelte';
	import { formatBitRate } from '$lib/utils/format';

	let { tag, name }: { tag: string; name: string } = $props();
	const sample = $derived(bandwidthSamples.get(tag));
	const result = $derived(
		sample &&
			`${'kbps' in sample ? formatBitRate((sample.kbps * 1000) / 8) : m.subscriptions_bandwidth_failed()} · ${sampleAge(sample)}`
	);
	const action = $derived(m.subscriptions_bandwidth_check_member({ name }));
</script>

{#snippet icon()}<Download size={14} aria-hidden="true" />{/snippet}
{#if $bandwidthSupported}
	<Button
		size="sm"
		variant="ghost"
		iconBefore={sample ? undefined : icon}
		disabled={!!bandwidthCheck.tag}
		loading={bandwidthCheck.tag === tag}
		title={`${action}. ${m.subscriptions_bandwidth_manual_hint()}`}
		ariaLabel={result ? `${action} — ${result}` : action}
		onclick={(event) => {
			event.stopPropagation();
			void checkBandwidth([tag]);
		}}
	>
		{result ?? m.subscriptions_bandwidth_speed()}
	</Button>
{/if}
