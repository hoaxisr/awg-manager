<!-- Скорость узла: число и полоса относительно самого быстрого узла того же прокси. -->
<script lang="ts">
	import { Meter } from '$lib/components/ui';
	import { m } from '$lib/i18n';

	interface Props {
		mbps?: number;
		/** Самый быстрый среди соседей. */
		max: number;
	}

	let { mbps, max }: Props = $props();

	const shown = $derived(mbps === undefined ? '' : mbps < 10 ? mbps.toFixed(1) : String(Math.round(mbps)));
</script>

{#if mbps !== undefined}
	<span class="speed">
		<span>{m.m_proxy_mbps({ mbps: shown })}</span>
		<span class="track"><Meter share={max > 0 ? mbps / max : 0} height={4} /></span>
	</span>
{:else}
	<span class="none">—</span>
{/if}

<style>
	.speed {
		display: inline-block;
		min-width: 84px;
		white-space: nowrap;
	}

	.track {
		display: block;
		margin-top: 4px;
	}

	.none {
		color: var(--color-text-muted);
	}
</style>
