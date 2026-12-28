<!-- «Трафик» карточки туннеля: скорость приёма и отдачи за час или сутки. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { LoadError } from '$lib/components/layout';
	import { TrafficChart } from '$lib/components/ui';
	import PeriodSelect from '$lib/components/trafficmonitor/PeriodSelect.svelte';
	import { TrafficHistory } from '$lib/components/trafficmonitor/state.svelte';
	import { current, endOf, peaks, total, traffic } from '$lib/stores/traffic.svelte';
	import { formatHourMinute } from '$lib/utils/format';
	import { m } from '$lib/i18n';

	let { id }: { id: string } = $props();

	const history = new TrafficHistory();
	onMount(() => {
		const offs = [history.start(), traffic.watch()];
		return () => offs.forEach((off) => off());
	});

	const out = $derived(history.data?.out ?? null);
	const rates = $derived(total(out, [id]));
	const now = $derived(current(traffic.data, [id]));
	const time = (sec: number) => formatHourMinute(new Date(sec * 1000));
</script>

<section class="kv-section">
	<div class="head">
		<h2 class="kv-title">{m.tunnel_card_traffic()}</h2>
		<PeriodSelect {history} periods={['1h', '24h']} />
	</div>
	{#if history.error}
		<LoadError title={m.overview_traffic_load_error()} error={history.error} onretry={history.reload} />
	{:else}
		<div class:stale={!!out && !history.ready} aria-busy={!history.ready}>
			<TrafficChart
				rxRates={peaks(rates.rx)}
				txRates={peaks(rates.tx)}
				currentRx={now.rx}
				currentTx={now.tx}
				height={120}
				startLabel={out ? time(out.start) : ''}
				endLabel={out ? time(endOf(out)) : ''}
			/>
		</div>
	{/if}
</section>

<style>
	.head {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 8px 12px;
		margin-bottom: 8px;
	}

	.stale {
		opacity: 0.55;
	}
</style>
