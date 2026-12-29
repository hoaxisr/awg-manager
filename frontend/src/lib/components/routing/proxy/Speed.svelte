<!-- Скорость узла: число и полоса относительно самого быстрого узла того же прокси. -->
<script lang="ts">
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
		<span class="track" aria-hidden="true"><i style:width="{max > 0 ? Math.min(100, (mbps / max) * 100) : 0}%"></i></span>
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
		height: 4px;
		margin-top: 4px;
		border-radius: var(--radius-sm);
		background: var(--color-bg-tertiary);
		overflow: hidden;
	}

	i {
		display: block;
		height: 100%;
		background: var(--color-accent);
	}

	.none {
		color: var(--color-text-muted);
	}
</style>
