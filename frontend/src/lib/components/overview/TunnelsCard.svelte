<!-- «Обзор» → Туннели: строка на управляемый туннель (системные и внешние — на /tunnels). -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { LoadError } from '$lib/components/layout';
	import { Badge } from '$lib/components/ui';
	import { awgKind, stateDetail, trafficText } from '$lib/components/tunnels/sections/awgRows';
	import { traffic } from '$lib/stores/traffic.svelte';
	import CardActions from './CardActions.svelte';
	import CardEmpty from './CardEmpty.svelte';
	import OverviewList from './OverviewList.svelte';
	import OverviewRow from './OverviewRow.svelte';
	import { checkLogs } from './checkLogs';
	import RowSide from './RowSide.svelte';
	import { rateText, uptimeText } from './tunnelLive';
	import { tunnels } from '$lib/stores/tunnels';
	import { phobosTroubles } from '$lib/components/tunnels/phobos/state.svelte';
	import { backendLabel } from '$lib/utils/backendAvailability';
	import { ticking } from '$lib/utils/countdown.svelte';
	import { glueUnits } from '$lib/utils/format';
	import { serverNow } from '$lib/utils/serverClock';
	import { setTunnelEnabled } from '$lib/utils/setTunnelEnabled';
	import { badgeState, isLive, tunnelStatus } from '$lib/utils/tunnelState';
	import ModuleRows from './ModuleRows.svelte';
	import { moduleTunnels } from '$lib/stores/moduleTunnels';
	import { m } from '$lib/i18n';
	import type { Tunnel } from '$lib/api/tunnels';

	const list = $derived($tunnels.data ?? []);
	const guests = $derived($moduleTunnels.data ?? []);
	const clock = ticking(() => (list.some((t) => isLive(t) && t.upSince) ? Infinity : 0));
	let busy = $state<Record<string, boolean>>({});
	const logs = checkLogs();
	const trouble = phobosTroubles();
	onMount(() => logs.watch());

	async function toggle(t: Tunnel): Promise<void> {
		busy[t.id] = true;
		await setTunnelEnabled(t, !t.enabled);
		busy[t.id] = false;
	}
</script>

{#if !$tunnels.data}
	{#if $tunnels.status === 'error'}
		<LoadError title={m.tunnels_load_error_title()} error={$tunnels.error} onretry={() => tunnels.refetch()} />
	{:else}
		<CardEmpty text={m.tunnels_loading()} />
	{/if}
{:else if list.length === 0 && guests.length === 0}
	<CardEmpty text={m.overview_tunnels_empty()} />
{:else}
	<OverviewList>
		{#each list as t (t.id)}
			{@const broken = trouble(t)}
			{@const st = broken ?? tunnelStatus(t)}
			{@const note = stateDetail(t)}
			{@const live = isLive(t)}
			{@const state = live ? uptimeText(t, serverNow(clock.now)) : ''}
			{@const counted = live ? traffic.data?.tunnels[t.id] : undefined}
			{@const rate = live ? rateText(t, traffic.data) : ''}
			{@const volume = trafficText(counted ? { ...t, rx: counted.rxTotal, tx: counted.txTotal } : t)}
			{@const check = t.check?.state === 'off' ? null : t.check}
			<OverviewRow
				checked={t.enabled}
				ontoggle={() => toggle(t)}
				busy={busy[t.id]}
				name={t.name}
				href="/tunnels/{t.id}"
				meta={[awgKind(t), backendLabel(t.backend)].filter(Boolean).join(' · ')}
				side={check || volume ? side : undefined}
			>
				{#snippet status()}
					<Badge state={badgeState(st.tone)}>{st.text()}</Badge>
					{#if state}<span class="live">{glueUnits(state)}</span>{/if}
					{#if note}<span class="note">{note}</span>{/if}
					{#if broken}<a class="kv-link" href="/tunnels/{t.id}?tab=obfuscation">{m.m_phobos_link_broken()}</a>{/if}
				{/snippet}
			</OverviewRow>
			{#snippet side()}
				<RowSide {check} entries={logs.data ? (logs.data[t.id] ?? []) : undefined} {rate} {volume} />
			{/snippet}
		{/each}
		<ModuleRows list={guests} logs={logs.data} />
	</OverviewList>
{/if}
{#if $moduleTunnels.error}
	<LoadError title={m.tunnels_module_load_failed()} error={$moduleTunnels.error} onretry={() => moduleTunnels.refetch()} />
{/if}
<CardActions add="/tunnels/new" addText={m.overview_tunnels_add()} href="/tunnels" text={m.overview_tunnels_all()} />

<style>
	.live {
		color: var(--color-text-secondary);
		font-size: 0.8125rem;
		font-variant-numeric: tabular-nums;
	}
	.note {
		color: var(--color-text-muted);
		font-size: 0.75rem;
	}
</style>
