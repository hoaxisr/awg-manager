<!-- Итог снимка и маршруты с долей; строка маршрута — ещё и отбор. -->
<script lang="ts">
	import { Button, Card, Meter } from '$lib/components/ui';
	import { locale, m } from '$lib/i18n';
	import { formatBytes, glueUnits } from '$lib/utils/format';
	import type { Summary } from './api';
	import { routeName, routeSub } from './view';

	interface Props {
		snap: Summary;
		/** Ключ отобранного маршрута. */
		selected: string;
		onroute: (key: string) => void;
	}

	let { snap, selected, onroute }: Props = $props();

	const n = (x: number) => x.toLocaleString(locale.current);
	const traffic = (x: { bytesIn: number; bytesOut: number }) =>
		glueUnits(`↓ ${formatBytes(x.bytesIn, 1)} · ↑ ${formatBytes(x.bytesOut, 1)}`);
	const pick = (key: string) => onroute(key === selected ? '' : key);
</script>

<Card>
	<div class="totals">
		<span><b>{n(snap.total)}</b> {m.m_connections_count_word({ count: snap.total })}</span>
		<span>{traffic(snap)}</span>
		<span class="kv-muted">TCP {n(snap.protocols.tcp)} · UDP {n(snap.protocols.udp)} · ICMP {n(snap.protocols.icmp)}</span>
	</div>
	<table class="kv-table routes" aria-label={m.m_connections_routes()}>
		<tbody>
			{#each snap.routes as r (r.key)}
				<!-- Нажатие по строке — для мыши; с клавиатуры то же делает ссылка в названии. -->
				<tr class:on={r.key === selected} onclick={() => pick(r.key)}>
					<td class="who">
						<Button variant="link" onclick={(e) => { e?.stopPropagation(); pick(r.key); }}>{routeName(r)}</Button>
						{#if routeSub(r)}<span class="kv-muted">· {routeSub(r)}</span>{/if}
					</td>
					<td class="share"><Meter share={snap.total ? r.count / snap.total : 0} /></td>
					<td class="kv-num num">{n(r.count)}</td>
					<td class="kv-num sum">{r.count ? traffic(r) : '—'}</td>
				</tr>
			{/each}
		</tbody>
	</table>
</Card>

<style>
	.totals {
		display: flex;
		align-items: baseline;
		flex-wrap: wrap;
		gap: 4px 28px;
		font-size: 14px;
	}

	.totals b {
		font-size: 20px;
		font-weight: 400;
	}

	tr {
		cursor: pointer;
	}

	tr.on {
		background: var(--color-accent-tint);
	}

	.who {
		overflow-wrap: anywhere;
		width: 44%;
	}

	.share {
		width: 30%;
	}

	.sum {
		color: var(--color-text-muted);
		white-space: nowrap;
	}

	@media (max-width: 760px) {
		.routes tbody tr {
			grid-template: 'who num' auto 'share share' auto / minmax(0, 1fr) auto;
		}

		.who {
			grid-area: who;
			width: auto;
		}

		.share {
			grid-area: share;
			width: auto;
		}

		.num {
			grid-area: num;
		}

		.sum {
			display: none;
		}
	}
</style>
