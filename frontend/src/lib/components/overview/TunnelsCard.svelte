<!-- «Обзор» → Туннели: строка на управляемый туннель (системные и внешние — на /tunnels). -->
<script lang="ts">
	import { Button, Toggle } from '$lib/components/ui';
	import { tunnels } from '$lib/stores/tunnels';
	import { notifications } from '$lib/stores/notifications';
	import { formatDuration, secondsSince } from '$lib/utils/format';
	import { isTunnelOn } from '$lib/utils/tunnelStatus';
	import { m } from '$lib/i18n';
	import type { TunnelListItem } from '$lib/types';

	const list = $derived<TunnelListItem[]>($tunnels.data?.tunnels ?? []);
	let busy = $state<Record<string, boolean>>({});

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
			case 'running':
				return {
					text: t.startedAt
						? m.overview_tunnel_connected_for({ duration: formatDuration(secondsSince(t.startedAt)) })
						: m.overview_tunnel_connected(),
					tone: 'ok',
				};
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
			<li class="row">
				<Toggle checked={isTunnelOn(t.status)} onchange={() => toggle(t)} loading={busy[t.id]} ariaLabel={t.name} size="sm" />
				<div class="name">
					<a href="/tunnels/{t.id}">{t.name}</a>
					<span class="meta">{t.type}{t.backend ? ` · ${t.backend}` : ''}</span>
				</div>
				<span class="state {st.tone}">{st.text}</span>
			</li>
		{/each}
	</ul>
{/if}
<div class="actions">
	<Button variant="primary" size="sm" href="/tunnels/new">{m.overview_tunnels_add()}</Button>
	<Button variant="secondary" size="sm" href="/tunnels">{m.overview_tunnels_import()}</Button>
</div>

<style>
	.rows {
		list-style: none;
		margin: 0;
		padding: 0;
	}
	.row {
		display: flex;
		align-items: center;
		gap: 0.75rem;
		padding: 0.5rem 0;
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
	.meta,
	.state.off {
		color: var(--color-text-muted);
		font-size: 0.75rem;
	}
	.state {
		font-size: 0.75rem;
		white-space: nowrap;
	}
	.state.ok {
		color: var(--color-success);
	}
	.state.warn {
		color: var(--color-warning);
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
		gap: 0.5rem;
		margin-top: 1rem;
	}
</style>
