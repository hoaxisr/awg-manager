<!-- «Монитор трафика»: что и за какое время показать, график по туннелям и прокси и сводка. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { LoadError, LoadingSpinner } from '$lib/components/layout';
	import { SegmentedControl } from '$lib/components/ui';
	import NoTunnels from '$lib/components/tunnels/NoTunnels.svelte';
	import { m } from '$lib/i18n';
	import { tunnels } from '$lib/stores/tunnels';
	import { moduleTunnels } from '$lib/stores/moduleTunnels';
	import { moduleTunnelHref } from '$lib/components/tunnels/sections/moduleRows';
	import { tunnelRow } from '$lib/stores/traffic.svelte';
	import { BAR, view, type Mode } from './series';
	import PeriodSelect, { PERIODS } from './PeriodSelect.svelte';
	import StackedBars from './StackedBars.svelte';
	import { TrafficHistory } from './state.svelte';
	import TrafficSummary from './TrafficSummary.svelte';

	const history = new TrafficHistory();
	onMount(() => history.start());

	let mode = $state<Mode>('speed');

	const modes = $derived([
		{ value: 'speed' as const, label: m.traffic_mode_speed() },
		{ value: 'volume' as const, label: m.traffic_mode_volume() },
	]);

	// Туннели компонентов — после туннелей ядра; не прочитались — монитор без них и говорит об этом.
	// Прокси называет сама история.
	const list = $derived(
		$tunnels.data && [
			...$tunnels.data.map((t) => ({ ...tunnelRow(t), href: `/tunnels/${t.id}` })),
			...($moduleTunnels.data ?? []).map((t) => ({ id: t.id, name: t.name, href: moduleTunnelHref(t.id) })),
			...(history.data?.out.proxies ?? []).map((p) => ({ ...p, proxy: true })),
		],
	);
	const shown = $derived(list && history.data ? view(history.data.out, list, BAR[history.data.period]) : null);
</script>

{#if list && $moduleTunnels.error}
	<LoadError title={m.tunnels_module_load_failed()} error={$moduleTunnels.error} onretry={() => moduleTunnels.refetch()} />
{/if}
{#if !list}
	{#if $tunnels.status === 'error'}
		<LoadError title={m.tunnels_load_error_title()} error={$tunnels.error} onretry={() => tunnels.refetch()} />
	{:else}
		<LoadingSpinner />
	{/if}
{:else if list.length === 0 && !history.error}
	<!-- Пока история не прочитана, есть ли прокси — неизвестно. -->
	{#if history.data}<NoTunnels />{:else}<LoadingSpinner />{/if}
{:else}
	<div class="controls">
		<SegmentedControl value={mode} options={modes} ariaLabel={m.traffic_mode()} onchange={(v) => (mode = v)} />
		<PeriodSelect {history} />
	</div>
	{#if history.error}
		<LoadError title={m.overview_traffic_load_error()} error={history.error} onretry={history.reload} />
	{:else if shown && history.data}
		<div class="monitor">
			<div class="layout" class:stale={!history.ready} aria-busy={!history.ready}>
				<div class="chart">
					<StackedBars {...shown} {mode} seconds={history.data.period === '3m'} />
					<p class="note">{m.traffic_note()}</p>
				</div>
				<TrafficSummary {...shown} {mode} period={PERIODS[history.data.period]()} />
			</div>
		</div>
	{:else}
		<LoadingSpinner />
	{/if}
{/if}

<style>
	.controls {
		display: flex;
		flex-wrap: wrap;
		gap: 10px 16px;
		margin-bottom: 20px;
	}
	/* Цвета туннелей различимы и при дальтонизме — подобраны на каждую тему отдельно (R085). */
	.monitor {
		--traffic-0: var(--ndwu-color-brand-60);
		--traffic-1: var(--ndwu-color-yellow-50);
		--traffic-2: var(--ndwu-color-violet-30);
		--traffic-3: var(--ndwu-color-red-60);
		--traffic-4: var(--ndwu-color-cyan-50);
		--traffic-rest: var(--ndwu-color-gray-30);
		container: monitor / inline-size;
	}
	:global([data-theme='dark']) .monitor {
		--traffic-0: var(--ndwu-color-brand-40);
		--traffic-1: var(--ndwu-color-yellow-30);
		--traffic-2: var(--ndwu-color-violet-40);
		--traffic-3: var(--ndwu-color-red-30);
		--traffic-4: var(--ndwu-color-green-40);
	}
	.layout {
		display: grid;
		grid-template-columns: minmax(0, 1fr);
		gap: 28px 32px;
		align-items: start;
	}
	.stale {
		opacity: 0.55;
	}
	.chart {
		min-width: 0;
	}
	.note {
		margin: 22px 0 0;
		font-size: 13px;
		color: var(--color-text-muted);
	}
	@container monitor (min-width: 720px) {
		.layout {
			grid-template-columns: minmax(0, 1fr) 300px;
		}
	}
</style>
