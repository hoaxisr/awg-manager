<!-- «Обзор» → Трафик: сумма по включённым туннелям, своим и компонентов, и прокси за час, под графиком — скорость
     за последний интервал и счётчики байт; есть прокси — ещё туннели и прокси порознь. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { LoadError } from '$lib/components/layout';
	import { TrafficChart } from '$lib/components/ui';
	import { counters, current, endOf, peaks, split, total, traffic, tunnelRow } from '$lib/stores/traffic.svelte';
	import { moduleTunnels } from '$lib/stores/moduleTunnels';
	import { tunnels } from '$lib/stores/tunnels';
	import { formatBitRate, formatBytes, formatHourMinute } from '$lib/utils/format';
	import CardEmpty from './CardEmpty.svelte';
	import RowSide from './RowSide.svelte';
	import { trafficSum } from './trafficSum';
	import { liveText } from './tunnelLive';
	import { m } from '$lib/i18n';

	onMount(() => traffic.watch());

	const own = $derived([...($tunnels.data ?? []), ...($moduleTunnels.data ?? [])].filter((t) => t.enabled).map(tunnelRow));
	const data = $derived(traffic.data);
	const proxies = $derived(data?.proxies ?? []);
	const sum = $derived(trafficSum(own, proxies));
	const ids = $derived(sum.ids);
	const parts = $derived(
		[
			{ name: m.overview_title_tunnels(), ids: split(own).lines.map((t) => t.id) },
			{ name: m.overview_title_proxies(), ids: split(proxies).lines.map((p) => p.id) },
		].filter((p) => p.ids.length > 0),
	);
	const rates = $derived(total(data, ids));
	const now = $derived(current(data, ids));
	const bytes = $derived(counters(data, ids));

	const time = (sec: number) => formatHourMinute(new Date(sec * 1000));
</script>

{#if $tunnels.data && own.length === 0 && proxies.length === 0}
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
	{#if proxies.length}
		<ul class="parts">
			{#each parts as p (p.name)}
				<li>
					<span>{p.name}</span>
					<div><RowSide check={null} entries={undefined} {...liveText(data, p.ids)} /></div>
				</li>
			{/each}
		</ul>
	{/if}
	{#if sum.note}<p class="note">{sum.note}</p>{/if}
	<div class="kv-links"><a class="kv-link" href="/traffic">{m.nav_item_traffic()}</a></div>
{/if}

<style>
	.stats {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(7rem, 1fr));
		gap: 0.5rem 1rem;
		margin: 0.75rem 0 0;
	}
	.parts {
		margin: 0.75rem 0 0;
		padding: 0;
		border-top: 1px solid var(--color-border);
		list-style: none;
	}
	.parts li {
		display: flex;
		justify-content: space-between;
		gap: 1rem;
		padding: 0.5rem 0;
		border-bottom: 1px solid var(--color-border);
		color: var(--color-text-primary);
	}
	.note {
		margin: 0.5rem 0 0.75rem;
		color: var(--color-text-muted);
		font-size: 0.75rem;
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
