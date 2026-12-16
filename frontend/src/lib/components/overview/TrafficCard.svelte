<!-- «Обзор» → Трафик туннелей: суммарный приём/отдача включённых туннелей за час. -->
<script lang="ts">
	import { TrafficChart } from '$lib/components/ui';
	import { tunnels } from '$lib/stores/tunnels';
	import { getTrafficRates, loadHistory, subscribeTraffic } from '$lib/stores/traffic';
	import { isTunnelOn } from '$lib/utils/tunnelStatus';
	import { m } from '$lib/i18n';
	import { sumRates } from './sumRates';

	const ids = $derived(($tunnels.data?.tunnels ?? []).filter((t) => isTunnelOn(t.status)).map((t) => t.id));
	let tick = $state(0);

	$effect(() => subscribeTraffic(() => tick++));
	$effect(() => {
		for (const id of ids) void loadHistory(id);
	});

	const total = $derived.by(() => {
		void tick;
		return sumRates(ids.map(getTrafficRates));
	});
</script>

{#if ids.length === 0}
	<p class="empty">{m.overview_traffic_empty()}</p>
{:else}
	<TrafficChart rxRates={total.rx} txRates={total.tx} height={160} />
{/if}

<style>
	.empty {
		padding: 1.5rem;
		border-radius: 8px;
		background: var(--color-bg-tertiary);
		color: var(--color-text-muted);
		text-align: center;
	}
</style>
