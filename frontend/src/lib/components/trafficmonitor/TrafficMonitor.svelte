<!-- «Монитор трафика»: режим и период, столбцы по туннелям, справа средняя скорость. -->
<script lang="ts">
	import { Button, SegmentedControl, type SegmentedOption } from '$lib/components/ui';
	import { api } from '$lib/api/client';
	import { startVisiblePoll } from '$lib/utils/visiblePoll';
	import { formatBitRate, formatBytes } from '$lib/utils/format';
	import { m } from '$lib/i18n';
	import { failureText } from '$lib/utils/failure';
	import type { MonitorPeriod, TrafficMonitorData } from '$lib/types';
	import { averages, barSeries, type MonitorMode } from './monitorSeries';
	import StackedBars from './StackedBars.svelte';
	import MonitorSide from './MonitorSide.svelte';

	let mode = $state<MonitorMode>('speed');
	let period = $state<MonitorPeriod>('3m');
	let data = $state<TrafficMonitorData | null>(null);
	let error = $state<string | null>(null);

	const modes: SegmentedOption<MonitorMode>[] = [
		{ value: 'speed', label: m.traffic_monitor_speed() },
		{ value: 'traffic', label: m.traffic_monitor_volume() },
	];
	const periods: SegmentedOption<MonitorPeriod>[] = [
		{ value: '3m', label: m.traffic_monitor_3m() },
		{ value: '1h', label: m.traffic_monitor_1h() },
		{ value: '3h', label: m.traffic_monitor_3h() },
		{ value: '24h', label: m.traffic_monitor_24h() },
	];

	// Опрос на период: короткий период — раз в шаг сбора (10 с), длинные — раз в минуту.
	$effect(() => {
		const p = period;
		return startVisiblePoll(async () => {
			try {
				const d = await api.getTrafficMonitor(p);
				if (p !== period) return; // ответ на прошлый период опоздал
				data = d;
				error = null;
			} catch (e) {
				error = failureText(m.failure_not_loaded(), e);
			}
		}, p === '3m' ? 10_000 : 60_000);
	});

	const bars = $derived(data ? barSeries(data, mode) : []);
	const rows = $derived(data ? averages(data).map((r) => ({ ...r, index: data!.tunnels.findIndex((t) => t.id === r.id) })) : []);
	const format = $derived(mode === 'speed' ? formatBitRate : (v: number) => formatBytes(v, 1));
</script>

<div class="controls">
	<SegmentedControl value={mode} options={modes} ariaLabel={m.traffic_monitor_mode()} onchange={(v) => (mode = v)} />
	<SegmentedControl value={period} options={periods} ariaLabel={m.traffic_monitor_period()} onchange={(v) => (period = v)} />
</div>

{#if error}<p class="error">{error}</p>{/if}

{#if data && data.tunnels.length === 0}
	<div class="empty">
		<p>{m.traffic_monitor_empty()}</p>
		<Button variant="primary" size="sm" href="/tunnels/new">{m.traffic_monitor_add()}</Button>
	</div>
{:else if data}
	<div class="layout">
		<StackedBars {bars} {format} withSeconds={period === '3m'} />
		<MonitorSide {rows} />
	</div>
{/if}

<style>
	.controls {
		display: flex;
		flex-wrap: wrap;
		gap: 1rem;
		margin-bottom: 1.5rem;
	}
	.layout {
		display: grid;
		grid-template-columns: minmax(0, 1fr) 300px;
		gap: 1.5rem;
		align-items: start;
	}
	@media (max-width: 960px) {
		.layout {
			grid-template-columns: 1fr;
		}
	}
	.empty {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 0.75rem;
		padding: 2rem;
		border-radius: 8px;
		background: var(--color-bg-tertiary);
		color: var(--color-text-muted);
	}
	.empty p {
		margin: 0;
	}
	.error {
		color: var(--color-error);
	}
</style>
