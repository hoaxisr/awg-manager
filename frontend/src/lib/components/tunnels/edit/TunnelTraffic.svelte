<!-- «Трафик» карточки туннеля: скорость приёма и отдачи за час или сутки. Свёрнут — история не читается. -->
<script lang="ts" module>
	import { createPersistedFlag } from '$lib/stores/persisted';

	/** Один выбор на все туннели этого браузера. */
	const open = createPersistedFlag('awgm-tunnel-traffic-open', true);
</script>

<script lang="ts">
	import { ChevronDown } from 'lucide-svelte';
	import { untrack } from 'svelte';
	import { LoadError } from '$lib/components/layout';
	import { Button, TrafficChart } from '$lib/components/ui';
	import PeriodSelect from '$lib/components/trafficmonitor/PeriodSelect.svelte';
	import { TrafficHistory } from '$lib/components/trafficmonitor/state.svelte';
	import { current, endOf, peaks, total, traffic } from '$lib/stores/traffic.svelte';
	import { formatHourMinute } from '$lib/utils/format';
	import { m } from '$lib/i18n';

	let { id }: { id: string } = $props();

	const history = new TrafficHistory();
	$effect(() => {
		if (!$open) return;
		// Период читает сама история: его смена не повод подписываться заново.
		const offs = untrack(() => [history.start(), traffic.watch()]);
		return () => offs.forEach((off) => off());
	});

	const out = $derived(history.data?.out ?? null);
	const rates = $derived(total(out, [id]));
	const now = $derived(current(traffic.data, [id]));
	const time = (sec: number) => formatHourMinute(new Date(sec * 1000));
</script>

<section class="kv-section">
	<div class="head">
		<h2 class="kv-title">
			<Button variant="link" class="fold" ariaExpanded={$open} onclick={() => ($open = !$open)}>
				{m.tunnel_card_traffic()}
				<span class="chevron" class:open={$open} aria-hidden="true"><ChevronDown size={18} /></span>
			</Button>
		</h2>
		{#if $open}<PeriodSelect {history} periods={['1h', '24h']} />{/if}
	</div>
	{#if $open && history.error}
		<LoadError title={m.overview_traffic_load_error()} error={history.error} onretry={history.reload} />
	{:else if $open}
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

	.head :global(.fold) {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		font: inherit;
		color: inherit;
	}

	.chevron {
		display: inline-flex;
		color: var(--color-text-muted);
	}

	.chevron.open {
		transform: rotate(180deg);
	}

	.stale {
		opacity: 0.55;
	}
</style>
