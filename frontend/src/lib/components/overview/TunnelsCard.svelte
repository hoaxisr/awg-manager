<!-- «Обзор» → Туннели: строка на управляемый туннель (системные и внешние — на /tunnels). -->
<script lang="ts">
	import { Badge, Button, Toggle } from '$lib/components/ui';
	import { tunnels } from '$lib/stores/tunnels';
	import { getTrafficRates, loadHistory, subscribeTraffic } from '$lib/stores/traffic';
	import { notifications } from '$lib/stores/notifications';
	import { formatBitRate, formatUptimeClock } from '$lib/utils/format';
	import { isTunnelOn } from '$lib/utils/tunnelStatus';
	import { m } from '$lib/i18n';
	import type { TunnelListItem } from '$lib/types';

	const list = $derived<TunnelListItem[]>($tunnels.data?.tunnels ?? []);
	let busy = $state<Record<string, boolean>>({});
	let tick = $state(0);
	let now = $state(Date.now());

	$effect(() => subscribeTraffic(() => tick++));
	$effect(() => {
		for (const t of list) if (isTunnelOn(t.status)) void loadHistory(t.id);
	});
	// Часы «подключён чч:мм:сс» идут каждую секунду, пока карточка на экране.
	$effect(() => {
		const timer = setInterval(() => (now = Date.now()), 1000);
		return () => clearInterval(timer);
	});

	/** Текущие приём/отдача (последняя точка истории); у выключенного туннеля — нет. */
	function rate(t: TunnelListItem): { rx: number; tx: number } | null {
		void tick;
		if (!isTunnelOn(t.status)) return null;
		const { rx, tx } = getTrafficRates(t.id);
		return { rx: rx.at(-1) ?? 0, tx: tx.at(-1) ?? 0 };
	}

	async function toggle(t: TunnelListItem): Promise<void> {
		busy = { ...busy, [t.id]: true };
		try {
			if (isTunnelOn(t.status)) {
				await tunnels.stop(t.id);
				notifications.success(m.tunnels_stopped_toast());
			} else {
				await tunnels.start(t.id);
				notifications.success(m.tunnels_started_toast());
			}
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.common_error());
		} finally {
			const { [t.id]: _, ...rest } = busy;
			busy = rest;
		}
	}

	function stateText(t: TunnelListItem): { text: string; tone: 'ok' | 'warn' | 'off' } {
		switch (t.status) {
			case 'running': {
				const started = Date.parse(t.startedAt ?? '');
				return {
					text: Number.isFinite(started)
						? m.overview_tunnel_connected_for({ duration: formatUptimeClock((now - started) / 1000) })
						: m.overview_tunnel_connected(),
					tone: 'ok',
				};
			}
			case 'broken':
				return { text: m.overview_tunnel_no_handshake(), tone: 'warn' };
			case 'starting':
				return { text: m.overview_tunnel_connecting(), tone: 'off' };
			default:
				return { text: m.overview_tunnel_off(), tone: 'off' };
		}
	}
</script>

{#if list.length === 0}
	<p class="empty">{m.overview_tunnels_empty()}</p>
{:else}
	<ul class="rows">
		{#each list as t (t.id)}
			{@const st = stateText(t)}
			{@const r = rate(t)}
			<li class="row">
				<Toggle checked={isTunnelOn(t.status)} onchange={() => toggle(t)} loading={busy[t.id]} ariaLabel={t.name} size="sm" />
				<div class="name">
					<a href="/tunnels/{t.id}">{t.name}</a>
					<span class="meta">{t.type}{t.backend ? ` · ${t.backend}` : ''}</span>
					<span class="pill"><Badge state={st.tone}>{st.text}</Badge></span>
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
	<Button variant="secondary" size="sm" href="/tunnels">{m.overview_tunnels_import()}</Button>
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
		text-decoration: none;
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
	.pill {
		align-self: flex-start;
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
		gap: 0.75rem;
		margin-top: 1rem;
	}
	.all {
		color: var(--color-accent);
		text-decoration: none;
	}
	.all:hover {
		text-decoration: underline;
	}
</style>
