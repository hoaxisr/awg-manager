<!-- «Обзор» → Трафик туннелей: сумма по включённым туннелям, своим и компонентов, за час, под графиком — скорость
     за последний интервал и счётчики байт. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { LoadError } from '$lib/components/layout';
	import { TrafficChart } from '$lib/components/ui';
	import { counters, current, endOf, peaks, total, traffic } from '$lib/stores/traffic.svelte';
	import { moduleTunnels } from '$lib/stores/moduleTunnels';
	import { tunnels } from '$lib/stores/tunnels';
	import { formatBitRate, formatBytes, formatHourMinute } from '$lib/utils/format';
	import CardEmpty from './CardEmpty.svelte';
	import { m } from '$lib/i18n';

	onMount(() => traffic.watch());

	const ids = $derived([...($tunnels.data ?? []), ...($moduleTunnels.data ?? [])].filter((t) => t.enabled).map((t) => t.id));
	const data = $derived(traffic.data);
	const rates = $derived(total(data, ids));
	const now = $derived(current(data, ids));
	const bytes = $derived(counters(data, ids));

	const time = (sec: number) => formatHourMinute(new Date(sec * 1000));
</script>

{#if $tunnels.data && ids.length === 0}
	<CardEmpty text={m.overview_traffic_empty()} />
{:else if traffic.error && !data}
	<LoadError title={m.overview_traffic_load_error()} error={traffic.error} onretry={() => traffic.reload()} />
{:else}
	<TrafficChart
		rxRates={peaks(rates.rx)}
		txRates={peaks(rates.tx)}
		currentRx={now.rx}
		currentTx={now.tx}
		height={106}
		startLabel={data ? time(data.start) : ''}
		endLabel={data ? time(endOf(data)) : ''}
	/>
	<dl class="stats">
		<div><dt>{m.overview_traffic_rx()}</dt><dd>{formatBitRate(now.rx)}</dd></div>
		<div><dt>{m.overview_traffic_tx()}</dt><dd>{formatBitRate(now.tx)}</dd></div>
		<div><dt>{m.overview_traffic_rx_total()}</dt><dd>{formatBytes(bytes.rx, 1)}</dd></div>
		<div><dt>{m.overview_traffic_tx_total()}</dt><dd>{formatBytes(bytes.tx, 1)}</dd></div>
	</dl>
	<div class="kv-links"><a class="kv-link" href="/traffic">{m.nav_item_traffic()}</a></div>
{/if}

<style>
	.stats {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(7rem, 1fr));
		gap: 0.5rem 1rem;
		margin: 0.75rem 0 0;
	}
	dt {
		color: var(--color-text-muted);
	}
	dd {
		margin: 0;
		color: var(--color-text-primary);
		font-variant-numeric: tabular-nums;
	}
</style>
