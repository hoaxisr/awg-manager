<!-- Правая карточка: суммарная средняя скорость, кольцо и туннели по убыванию. -->
<script lang="ts">
	import { formatBitRate } from '$lib/utils/format';
	import { m } from '$lib/i18n';
	import SpeedDonut from './SpeedDonut.svelte';
	import { tunnelColor } from './monitorSeries';

	interface Props {
		/** Средние по туннелям (уже отсортированы); index — место в ответе, для цвета. */
		rows: { id: string; name: string; rx: number; tx: number; index: number }[];
	}

	let { rows }: Props = $props();

	const rx = $derived(rows.reduce((s, r) => s + r.rx, 0));
	const tx = $derived(rows.reduce((s, r) => s + r.tx, 0));
</script>

<aside class="side">
	<h3>{m.traffic_monitor_avg()}</h3>
	<div class="totals"><span>↓ {formatBitRate(rx)}</span><span>↑ {formatBitRate(tx)}</span></div>
	<SpeedDonut parts={rows.map((r) => ({ index: r.index, value: r.rx + r.tx }))} />
	<ul>
		{#each rows as r (r.id)}
			<li>
				<span class="swatch" style:background={tunnelColor(r.index)}></span>
				<span class="name">{r.name}</span>
				<span class="rates">↓ {formatBitRate(r.rx)} ↑ {formatBitRate(r.tx)}</span>
			</li>
		{/each}
	</ul>
</aside>

<style>
	.side {
		padding: 1.25rem;
		border: 1px solid var(--color-border);
		border-radius: 8px;
	}
	h3 {
		margin: 0 0 0.75rem;
		font-size: 0.8125rem;
		font-weight: 500;
		text-transform: uppercase;
	}
	.totals {
		display: flex;
		justify-content: space-between;
		padding-bottom: 0.75rem;
		margin-bottom: 1rem;
		border-bottom: 1px solid var(--color-border);
	}
	ul {
		list-style: none;
		margin: 1rem 0 0;
		padding: 0;
	}
	li {
		display: grid;
		grid-template-columns: 12px 1fr;
		gap: 0.125rem 0.5rem;
		align-items: center;
		padding: 0.5rem 0;
		border-bottom: 1px solid var(--color-border);
	}
	.swatch {
		width: 12px;
		height: 12px;
		border-radius: 2px;
	}
	.name {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.rates {
		grid-column: 2;
		color: var(--color-text-muted);
		font-size: 0.75rem;
	}
</style>
