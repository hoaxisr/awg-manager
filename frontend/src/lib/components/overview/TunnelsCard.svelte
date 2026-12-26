<!-- «Обзор» → Туннели: строка на управляемый туннель (системные и внешние — на /tunnels). -->
<script lang="ts">
	import { LoadError } from '$lib/components/layout';
	import { Badge, Button, PingButton, Toggle } from '$lib/components/ui';
	import { awgVersionLabel } from '$lib/components/tunnels/sections/awgRows';
	import { watchLinkChecks } from '$lib/components/tunnels/linkChecks.svelte';
	import { tunnels } from '$lib/stores/legacyTunnels';
	import { getCurrentTrafficRate, loadHistory, subscribeTraffic } from '$lib/stores/traffic';
	import { backendLabel } from '$lib/utils/backendAvailability';
	import { formatBitRate, formatDuration } from '$lib/utils/format';
	import { serverNow } from '$lib/utils/serverClock';
	import { checkTunnelLink, toggleTunnel } from '$lib/utils/tunnelActions';
	import { TONE_BADGE, toggleBlock, tunnelPing, tunnelState } from '$lib/utils/legacyTunnelState';
	import { isTunnelOn } from '$lib/utils/tunnelStatus';
	import { m } from '$lib/i18n';
	import type { TunnelListItem } from '$lib/types';

	const connectivity = tunnels.connectivityMap;
	const list = $derived<TunnelListItem[]>($tunnels.data?.tunnels ?? []);
	let busy = $state<Record<string, boolean>>({});
	let checking = $state<Record<string, boolean>>({});
	let tick = $state(0);
	let now = $state(serverNow());

	watchLinkChecks(() => list);

	$effect(() => subscribeTraffic(() => tick++));
	$effect(() => {
		for (const t of list) if (isTunnelOn(t.status)) void loadHistory(t.id);
	});
	// Время работы идёт каждую секунду, пока карточка на экране.
	$effect(() => {
		const timer = setInterval(() => (now = serverNow()), 1000);
		return () => clearInterval(timer);
	});

	/** Текущие приём/отдача (последняя сырая точка); у выключенного туннеля — нет. */
	function rate(t: TunnelListItem): { rx: number; tx: number } | null {
		void tick;
		if (!isTunnelOn(t.status)) return null;
		return getCurrentTrafficRate(t.id);
	}

	function uptime(t: TunnelListItem): string | undefined {
		const started = Date.parse(t.startedAt ?? '');
		return Number.isFinite(started) ? formatDuration(Math.max(0, Math.floor((now - started) / 1000))) : undefined;
	}

	async function toggle(t: TunnelListItem): Promise<void> {
		busy[t.id] = true;
		await toggleTunnel(t);
		busy[t.id] = false;
	}

	async function check(t: TunnelListItem): Promise<void> {
		checking[t.id] = true;
		await checkTunnelLink(t.id, t.name);
		checking[t.id] = false;
	}
</script>

{#if !$tunnels.data}
	{#if $tunnels.status === 'error'}
		<LoadError title={m.tunnels_load_error_title()} error={$tunnels.error} onretry={() => tunnels.refetch()} />
	{:else}
		<p class="empty">{m.tunnels_loading()}</p>
	{/if}
{:else if list.length === 0}
	<p class="empty">{m.overview_tunnels_empty()}</p>
{:else}
	<ul class="rows">
		{#each list as t (t.id)}
			{@const conn = $connectivity.get(t.id)}
			{@const st = tunnelState(t, conn, now)}
			{@const ping = tunnelPing(t, conn)}
			{@const r = rate(t)}
			{@const note = st.kind === 'up' ? uptime(t) : st.reason}
			<li class="row">
				<Toggle
					checked={isTunnelOn(t.status)}
					onchange={() => toggle(t)}
					loading={busy[t.id]}
					disabled={toggleBlock(t) !== undefined}
					ariaLabel={t.name}
					size="sm"
					spinner="overlay"
					controlled
				/>
				<div class="name">
					<a href="/tunnels/{t.id}">{t.name}</a>
					<span class="meta">{[awgVersionLabel(t.awgVersion), backendLabel(t.backend)].filter(Boolean).join(' · ')}</span>
					<div class="status">
						<Badge state={TONE_BADGE[st.tone]}>{st.label}</Badge>
						{#if ping}
							<PingButton
								label={ping.label}
								state={ping.state}
								title={ping.title}
								checking={checking[t.id]}
								ariaLabel={m.tunnel_ping_aria({ name: t.name, ping: ping.label })}
								refreshIcon
								onclick={() => void check(t)}
							/>
						{/if}
						{#if note}<span class="note">{note}</span>{/if}
						{#if t.locked}<span class="note">{toggleBlock(t)}</span>{/if}
					</div>
				</div>
				{#if r}
					<span class="rates">↓ {formatBitRate(r.rx)}<br />↑ {formatBitRate(r.tx)}</span>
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
	.note {
		color: var(--color-text-muted);
		font-size: 0.75rem;
	}
	.rates {
		color: var(--color-text-muted);
		font-size: 0.8125rem;
		text-align: right;
		white-space: nowrap;
	}
	.empty {
		padding: 1.5rem;
		border-radius: 8px;
		background: var(--color-bg-tertiary);
		color: var(--color-text-muted);
		text-align: center;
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
