<!-- «Обзор» → Трафик туннелей: суммарный приём/отдача включённых туннелей за час,
     под графиком — текущая скорость и счётчики байт. -->
<script lang="ts">
	import { TrafficChart } from '$lib/components/ui';
	import { tunnels } from '$lib/stores/tunnels';
	import { getTotalCurrentRate, getTotalTrafficBytes, getTotalTrafficRates, getTotalTrafficSpanSec, loadHistory, subscribeTraffic } from '$lib/stores/traffic';
	import { formatBytesLocale, formatChartRate, formatTime } from '$lib/utils/format';
	import { isTunnelOn } from '$lib/utils/tunnelStatus';
	import { m } from '$lib/i18n';

	const on = $derived(($tunnels.data?.tunnels ?? []).filter((t) => isTunnelOn(t.status)));
	const ids = $derived(on.map((t) => t.id));
	// До первого SSE (жёсткая перезагрузка) счётчики берём из REST-списка туннелей.
	const initialBytes = $derived(Object.fromEntries(on.map((t) => [t.id, { rx: t.rxBytes ?? 0, tx: t.txBytes ?? 0 }])));
	let tick = $state(0);

	$effect(() => subscribeTraffic(() => tick++));
	$effect(() => {
		for (const id of ids) void loadHistory(id);
	});

	const total = $derived.by(() => {
		void tick;
		return getTotalTrafficRates(ids);
	});
	const current = $derived.by(() => {
		void tick;
		return getTotalCurrentRate(ids);
	});
	const bytes = $derived.by(() => {
		void tick;
		return getTotalTrafficBytes(ids, initialBytes);
	});

	// Окно берём из сырой истории: после прореживания длина ряда его не выражает.
	const edges = $derived.by(() => {
		void tick;
		const spanSec = getTotalTrafficSpanSec(ids);
		const now = Date.now();
		return { start: formatTime(new Date(now - spanSec * 1000).toISOString()), end: formatTime(new Date(now).toISOString()) };
	});
</script>

{#if ids.length === 0}
	<p class="empty">{m.overview_traffic_empty()}</p>
{:else}
	<TrafficChart rxRates={total.rx} txRates={total.tx} currentRx={current.rx} currentTx={current.tx} height={160} startLabel={edges.start} endLabel={edges.end} />
	<dl class="stats">
		<div><dt>{m.overview_traffic_rx()}</dt><dd>{formatChartRate(current.rx)}</dd></div>
		<div><dt>{m.overview_traffic_tx()}</dt><dd>{formatChartRate(current.tx)}</dd></div>
		<div><dt>{m.overview_traffic_rx_total()}</dt><dd>{formatBytesLocale(bytes.rx)}</dd></div>
		<div><dt>{m.overview_traffic_tx_total()}</dt><dd>{formatBytesLocale(bytes.tx)}</dd></div>
	</dl>
	<a class="all" href="/traffic">{m.nav_item_traffic()}</a>
{/if}

<style>
	.stats {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(7rem, 1fr));
		gap: 0.5rem 1rem;
		margin: 0.75rem 0 0;
	}
	@media (max-width: 760px) {
		.stats {
			grid-template-columns: repeat(2, minmax(0, 1fr));
		}
	}
	dt {
		color: var(--color-text-muted);
	}
	dd {
		margin: 0;
		color: var(--color-text-primary);
		font-variant-numeric: tabular-nums;
	}
	.all {
		display: inline-block;
		margin-top: 0.5rem;
		color: var(--color-accent);
		text-decoration: none;
	}
	.all:hover {
		text-decoration: underline;
	}
	.empty {
		padding: 1.5rem;
		border-radius: 8px;
		background: var(--color-bg-tertiary);
		color: var(--color-text-muted);
		text-align: center;
	}
</style>
