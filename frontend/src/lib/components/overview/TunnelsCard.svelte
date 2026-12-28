<!-- «Обзор» → Туннели: строка на управляемый туннель (системные и внешние — на /tunnels). -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { LoadError } from '$lib/components/layout';
	import { Badge, Button, Toggle, type StatusDotVariant } from '$lib/components/ui';
	import { awgKind, stateDetail, trafficText } from '$lib/components/tunnels/sections/awgRows';
	import { traffic } from '$lib/stores/traffic.svelte';
	import CardEmpty from './CardEmpty.svelte';
	import { checkLogs } from './checkLogs';
	import TunnelPing from './TunnelPing.svelte';
	import { rateText, uptimeText } from './tunnelLive';
	import { tunnels } from '$lib/stores/tunnels';
	import { backendLabel } from '$lib/utils/backendAvailability';
	import { ticking } from '$lib/utils/countdown.svelte';
	import { glueUnits } from '$lib/utils/format';
	import { serverNow } from '$lib/utils/serverClock';
	import { setTunnelEnabled } from '$lib/utils/setTunnelEnabled';
	import { isLive, tunnelStatus } from '$lib/utils/tunnelState';
	import { m } from '$lib/i18n';
	import type { Tunnel } from '$lib/api/tunnels';

	const BADGE: Partial<Record<StatusDotVariant, 'ok' | 'warn' | 'err'>> = { success: 'ok', warning: 'warn', error: 'err' };

	const list = $derived($tunnels.data ?? []);
	const clock = ticking(() => (list.some((t) => isLive(t) && t.upSince) ? Infinity : 0));
	let busy = $state<Record<string, boolean>>({});
	const logs = checkLogs();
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
{:else if list.length === 0}
	<CardEmpty text={m.overview_tunnels_empty()} />
{:else}
	<ul class="rows">
		{#each list as t (t.id)}
			{@const st = tunnelStatus(t)}
			{@const note = stateDetail(t)}
			{@const live = isLive(t)}
			{@const state = live ? uptimeText(t, serverNow(clock.now)) : ''}
			{@const counted = live ? traffic.data?.tunnels[t.id] : undefined}
			{@const rate = live ? rateText(t, traffic.data) : ''}
			{@const volume = trafficText(counted ? { ...t, rx: counted.rxTotal, tx: counted.txTotal } : t)}
			{@const check = t.check?.state === 'off' ? null : t.check}
			<li class="row">
				<Toggle
					checked={t.enabled}
					onchange={() => toggle(t)}
					loading={busy[t.id]}
					disabled={busy[t.id]}
					ariaLabel={t.name}
					size="sm"
					spinner="overlay"
					controlled
				/>
				<div class="name">
					<a href="/tunnels/{t.id}">{t.name}</a>
					<span class="meta">{[awgKind(t), backendLabel(t.backend)].filter(Boolean).join(' · ')}</span>
					<div class="status">
						<Badge state={BADGE[st.tone] ?? 'off'}>{st.text()}</Badge>
						{#if state}<span class="live">{glueUnits(state)}</span>{/if}
						{#if note}<span class="note">{note}</span>{/if}
					</div>
				</div>
				{#if check || volume}
					<div class="side">
						{#if check}<TunnelPing {check} entries={logs.data ? (logs.data[t.id] ?? []) : undefined} />{/if}
						{#if volume}
							<div class="rates">
								{#if rate}<div class="now">{glueUnits(rate)}</div>{/if}
								{glueUnits(m.tunnel_traffic_total({ volume }))}
							</div>
						{/if}
					</div>
				{/if}
			</li>
		{/each}
	</ul>
{/if}
<div class="actions">
	<Button variant="secondary" size="sm" href="/tunnels/new">{m.overview_tunnels_add()}</Button>
	<a class="all" href="/tunnels">{m.overview_tunnels_all()}</a>
</div>

<style>
	.rows {
		container-type: inline-size;
		list-style: none;
		margin: 0;
		padding: 0;
	}
	.row {
		display: flex;
		align-items: flex-start;
		gap: 0.75rem;
		padding: 0.75rem 0;
		border-bottom: 1px solid var(--color-border);
	}
	.name {
		display: flex;
		flex: 1;
		min-width: 0;
		flex-direction: column;
	}
	.name a {
		overflow: hidden;
		color: var(--color-text-primary);
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.name a:hover {
		color: var(--color-accent);
	}
	.meta {
		margin: 2px 0 6px;
		color: var(--color-text-muted);
		font-size: 0.75rem;
	}
	.status {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 2px 8px;
	}
	.live {
		color: var(--color-text-secondary);
		font-size: 0.8125rem;
		font-variant-numeric: tabular-nums;
	}
	.note {
		color: var(--color-text-muted);
		font-size: 0.75rem;
	}
	.rates {
		color: var(--color-text-muted);
		font-size: 0.75rem;
		font-variant-numeric: tabular-nums;
		text-align: right;
	}
	.now {
		color: var(--color-text-primary);
		font-size: 0.8125rem;
	}
	@container (max-width: 420px) {
		.row {
			flex-wrap: wrap;
		}
		/* Рядом с переключателем — только имя; трафик под ним с тем же отступом. */
		.name {
			flex-basis: calc(100% - 48px);
		}
		.side {
			flex-basis: 100%;
			margin-top: -4px;
			padding-left: 48px;
		}
		.side :global(.ping) {
			justify-content: flex-start;
		}
		.rates {
			text-align: left;
		}
	}
	.actions {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 0.75rem;
		margin-top: 1rem;
	}
	.all {
		color: var(--color-accent);
	}
</style>
