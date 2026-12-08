<script lang="ts">
	import { Download } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { Button } from '$lib/components/ui';
	import { bandwidthCheck, bandwidthSamples, checkBandwidth } from '$lib/stores/memberBandwidth.svelte';

	let { tag, name }: { tag: string; name: string } = $props();
	const sample = $derived(bandwidthSamples.get(tag));
	const result = $derived(
		sample && ('kbps' in sample ? m.bandwidth_rate({ rate: sample.kbps }) : m.bandwidth_failed())
	);
	const action = $derived(m.bandwidth_check_member({ name }));
</script>

{#snippet icon()}<Download size={14} aria-hidden="true" />{/snippet}
<Button
	size="sm"
	variant="ghost"
	iconBefore={sample ? undefined : icon}
	disabled={!!bandwidthCheck.tag}
	loading={bandwidthCheck.tag === tag}
	title={action}
	ariaLabel={result ? `${action} — ${result}` : action}
	onclick={(event) => {
		event.stopPropagation();
		void checkBandwidth([tag]);
	}}
>
	{result ?? m.bandwidth_speed()}
</Button>
