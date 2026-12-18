<script lang="ts">
	import { MoreVertical } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { Badge, Button } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { copyToClipboard } from '$lib/utils/clipboard';
	import type { WarpHit } from '$lib/types/warpscout';
	import WarpHitRowMenu from './WarpHitRowMenu.svelte';
	import { countryFlag, latencyTone, signatureProfileLabel } from './warpscoutUi';

	interface Props {
		/** Уже отсортированные результаты: первая строка получает метку «лучший». */
		hits: WarpHit[];
		showTgCol?: boolean;
		oncreate: (h: WarpHit) => void;
		onswap: (h: WarpHit) => void;
		onexport?: (h: WarpHit) => void;
	}

	let { hits, showTgCol = true, oncreate, onswap, onexport }: Props = $props();

	let rowMenuHit = $state<WarpHit | null>(null);
	let rowMenuIndex = $state(-1);
	let rowMenuPos = $state({ top: 0, right: 16 });
	let rowMenuTriggerEl = $state<HTMLButtonElement | null>(null);
	const activeMenuHit = $derived(
		rowMenuHit ? (hits.find((item) => item.endpoint === rowMenuHit?.endpoint) ?? null) : null,
	);

	function toggleRowMenu(h: WarpHit, e: MouseEvent): void {
		e.stopPropagation();
		if (rowMenuHit?.endpoint === h.endpoint) {
			rowMenuHit = null;
			rowMenuIndex = -1;
			return;
		}
		const btn = e.currentTarget as HTMLButtonElement;
		const rect = btn.getBoundingClientRect();
		const menuH = onexport ? 86 : 48;
		const spaceBelow = window.innerHeight - rect.bottom - 12;
		const openUp = spaceBelow < menuH && rect.top > menuH + 12;
		rowMenuPos = {
			top: openUp ? Math.max(8, rect.top - menuH - 4) : rect.bottom + 4,
			right: Math.max(8, window.innerWidth - rect.right),
		};
		rowMenuTriggerEl = btn;
		rowMenuIndex = hits.findIndex((item) => item.endpoint === h.endpoint);
		rowMenuHit = h;
	}

	function closeRowMenu(): void {
		rowMenuHit = null;
		rowMenuIndex = -1;
	}

	function restoreRowMenuFocus(): void {
		rowMenuTriggerEl?.focus({ preventScroll: true });
	}

	$effect(() => {
		if (!rowMenuHit) return;
		const idx = hits.findIndex((item) => item.endpoint === rowMenuHit?.endpoint);
		if (idx === rowMenuIndex) return;
		closeRowMenu();
		if (idx !== -1) restoreRowMenuFocus();
	});

	async function copyEndpoint(ep: string): Promise<void> {
		const ok = await copyToClipboard(ep);
		if (ok) notifications.success(m.warpscout_copied_ep({ endpoint: ep }));
		else notifications.error(m.warpscout_copy_failed());
	}
</script>

<div class="hits-table-wrap">
	<table class="hits">
		<thead>
			<tr>
				<th>Endpoint</th>
				<th>{m.warpscout_col_location()}</th>
				<th>{m.warpscout_col_latency()}</th>
				{#if showTgCol}<th>Telegram</th>{/if}
				<th class="col-actions"></th>
				<th class="col-menu"></th>
			</tr>
		</thead>
		<tbody>
			{#each hits as h, i (h.endpoint)}
				{@const tone = latencyTone(h.pingMs)}
				<tr>
					<td class="col-ep">
						<span class="ep-cell">
							<span class="ep">{h.endpoint}</span>
							{#if i === 0}<Badge state="ok" uppercase>{m.freevpn_hit_best()}</Badge>{/if}
						</span>
					</td>
					<td class="col-geo">
						{#if h.loc}<span class="flag">{countryFlag(h.loc)}</span>{/if}
						<span class="colo">{h.colo || h.loc || '—'}</span>
						{#if h.colo && h.loc}<span class="sub">· {h.loc}</span>{/if}
						{#if h.awg}
							<span
								class="sub awg"
								title={`${signatureProfileLabel(h.awg.signatureProfile)} · Jc ${h.awg.jc} · ${h.awg.jmin}–${h.awg.jmax}${h.awg.generatedDomain ? ` · ${h.awg.generatedDomain}` : ''}`}
							>
								{h.awg.generatedDomain || signatureProfileLabel(h.awg.signatureProfile)}
							</span>
						{/if}
					</td>
					<td
						class="col-lat lat-{tone}"
						title={h.handshakeMs > 0 ? m.warpscout_handshake_tip({ ms: h.handshakeMs }) : undefined}
					>
						{h.pingMs > 0 ? m.warpscout_ms({ ms: h.pingMs }) : '—'}
					</td>
					{#if showTgCol}
						<td class="col-tg">
							{#if h.tgOk}<span class="tg-ok">✓</span>{:else}<span class="sub">—</span>{/if}
						</td>
					{/if}
					<td class="col-actions">
						<span class="actions">
							<Button size="sm" title={m.warpscout_create_tunnel_tip()} onclick={() => oncreate(h)}>
								{m.freevpn_hit_create()}
							</Button>
							<Button size="sm" title={m.warpscout_swap_ep_tip()} onclick={() => onswap(h)}>
								{m.freevpn_hit_swap()}
							</Button>
						</span>
					</td>
					<td class="col-menu">
						<!-- Переключатель с aria-expanded: IconButton его не умеет, поэтому кнопка своя. -->
						<button
							type="button"
							class="row-more-btn"
							aria-label={m.warpscout_row_more_aria()}
							title={m.warpscout_row_more_aria()}
							aria-expanded={rowMenuHit?.endpoint === h.endpoint}
							onclick={(e) => toggleRowMenu(h, e)}
						>
							<MoreVertical size={16} aria-hidden="true" />
						</button>
					</td>
				</tr>
			{/each}
		</tbody>
	</table>
</div>

<WarpHitRowMenu
	hit={activeMenuHit}
	pos={rowMenuPos}
	{onexport}
	oncopy={(ep) => void copyEndpoint(ep)}
	onclose={closeRowMenu}
	onrestorefocus={restoreRowMenuFocus}
/>

<style>
	/* Вид таблицы — как у «Туннелей» (TunnelTable). */
	.hits-table-wrap {
		max-height: 32rem;
		overflow: auto;
	}
	.hits {
		width: 100%;
		border-collapse: collapse;
		font-size: 14px;
		color: var(--color-text-primary);
	}
	th {
		position: sticky;
		top: 0;
		z-index: 1;
		padding: 8px 12px;
		text-align: left;
		font-size: 12px;
		font-weight: 500;
		color: var(--color-text-muted);
		background: var(--color-bg-tertiary);
		white-space: nowrap;
	}
	td {
		padding: 10px 12px;
		border-bottom: 1px solid var(--color-border);
		vertical-align: middle;
		white-space: nowrap;
	}
	.ep-cell {
		display: inline-flex;
		align-items: center;
		gap: 8px;
	}
	.ep {
		font-family: var(--font-mono);
		font-size: 13px;
	}
	.col-geo {
		white-space: normal;
	}
	.colo {
		font-weight: 500;
	}
	.sub {
		color: var(--color-text-muted);
	}
	.awg {
		display: inline-block;
		max-width: 10rem;
		margin-left: 4px;
		overflow: hidden;
		text-overflow: ellipsis;
		vertical-align: bottom;
		white-space: nowrap;
		font-size: 12px;
	}
	.lat-ok {
		color: var(--latency-color-ok, var(--color-success));
	}
	.lat-slow {
		color: var(--latency-color-slow, var(--color-warning));
	}
	.lat-fail {
		color: var(--latency-color-fail, var(--color-error));
	}
	.tg-ok {
		color: var(--color-success);
	}
	.col-actions,
	.col-menu {
		width: 1%;
		text-align: right;
	}
	.actions {
		display: inline-flex;
		gap: 8px;
	}
	.row-more-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 28px;
		height: 28px;
		padding: 0;
		border: 1px solid transparent;
		border-radius: 6px;
		background: transparent;
		color: var(--color-text-muted);
		cursor: pointer;
	}
	.row-more-btn:hover,
	.row-more-btn[aria-expanded='true'] {
		background: var(--color-bg-hover);
		color: var(--color-text-primary);
	}
	.row-more-btn:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: 2px;
	}

	/* Телефон — как у TunnelTable: строка = [две линии | ⋮], кнопки действий третьей линией. */
	@media (max-width: 760px) {
		.hits-table-wrap {
			max-height: none;
			overflow: visible;
		}
		thead {
			display: none;
		}
		.hits,
		tbody {
			display: block;
		}
		tbody tr {
			display: grid;
			grid-template-columns: minmax(0, 1fr) auto auto;
			grid-template-areas:
				'ep lat menu'
				'geo tg menu'
				'actions actions actions';
			align-items: center;
			column-gap: 8px;
			row-gap: 4px;
			padding: 8px 12px;
			border-bottom: 1px solid var(--color-border);
		}
		td {
			padding: 0;
			border: 0;
			min-width: 0;
		}
		.col-ep {
			grid-area: ep;
		}
		.col-geo {
			grid-area: geo;
			font-size: 12px;
			color: var(--color-text-muted);
		}
		.col-lat {
			grid-area: lat;
		}
		.col-tg {
			grid-area: tg;
			font-size: 12px;
		}
		.col-menu {
			grid-area: menu;
		}
		.col-actions {
			grid-area: actions;
			width: auto;
			padding-top: 4px;
			text-align: left;
		}
		.actions {
			flex-wrap: wrap;
		}
	}
</style>
