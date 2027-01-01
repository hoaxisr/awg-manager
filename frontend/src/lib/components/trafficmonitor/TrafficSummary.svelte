<!-- Сводка справа: сумма за период, доли туннелей и прокси кольцом и списком. -->
<script lang="ts">
	import { locale, m } from '$lib/i18n';
	import { sum } from '$lib/stores/traffic.svelte';
	import { byVolume, format, lineName, measure, volume, type Line, type Mode } from './series';
	import ShareRing from './ShareRing.svelte';

	interface Props {
		lines: Line[];
		/** Секунд в периоде. */
		span: number;
		mode: Mode;
		/** Период словами. */
		period: string;
	}

	let { lines, span, mode, period }: Props = $props();

	const text = (bytes: number) => format(mode, measure(mode, bytes, span));
	const total = (of: (t: Line) => number) => sum(lines.map(of));
	const all = $derived(total(volume));

	const percent = (part: number) => part.toLocaleString(locale.current, { style: 'percent', maximumFractionDigits: 0 });
	const share = (t: Line) => (volume(t) / all < 0.01 ? `< ${percent(0.01)}` : percent(volume(t) / all));
</script>

<section class="summary">
	<h2 class="kv-title">{mode === 'speed' ? m.traffic_avg_title({ period }) : m.traffic_total_title({ period })}</h2>
	<div class="total">
		<ShareRing parts={lines.map((t) => ({ color: t.color, value: volume(t) }))} text={text(all)} />
		<dl>
			<div><dt>{mode === 'speed' ? m.overview_traffic_rx() : m.overview_traffic_rx_total()}</dt><dd>{text(total((t) => t.rx))}</dd></div>
			<div><dt>{mode === 'speed' ? m.overview_traffic_tx() : m.overview_traffic_tx_total()}</dt><dd>{text(total((t) => t.tx))}</dd></div>
		</dl>
	</div>
	<ul>
		{#each byVolume(lines) as t (t.id)}
			<li>
				<i style:background-color={t.color}></i>
				<span class="name">
					{#if t.rest}{lineName(t)}{:else}<a class="kv-link" href={t.href}>{t.name}</a>{#if t.proxy}<span class="kind">{m.traffic_kind_proxy()}</span>{/if}{/if}
				</span>
				{#if volume(t) > 0}
					<span>{share(t)}</span>
					<small>↓&nbsp;{text(t.rx)} &nbsp;↑&nbsp;{text(t.tx)}</small>
					{#each t.inside ?? [] as p (p.id)}
						<small class="inside">{p.proxy ? m.traffic_inside() : m.traffic_inside_tunnel()} <a class="kv-link" href={p.href}>{p.name}</a><br />↓&nbsp;{text(p.rx)} &nbsp;↑&nbsp;{text(p.tx)}</small>
					{/each}
				{:else}
					<small>{m.traffic_none_row()}</small>
				{/if}
			</li>
		{/each}
	</ul>
</section>

<style>
	.summary {
		min-width: 0;
		color: var(--color-text-primary);
	}
	dl {
		display: grid;
		grid-template-columns: 1fr 1fr;
		gap: 12px 16px;
		margin: 14px 0;
	}
	/* Сводка под графиком, а не справа. */
	@container monitor (max-width: 719px) {
		.total {
			display: grid;
			grid-template-columns: 168px minmax(0, 1fr);
			gap: 0 28px;
			align-items: center;
		}
		dl {
			grid-template-columns: 1fr;
		}
	}
	dt {
		font-size: 13px;
		color: var(--color-text-muted);
	}
	dd {
		margin: 0;
		font-size: 16px;
		font-weight: 500;
	}
	ul {
		margin: 0;
		padding: 0;
		border-top: 1px solid var(--color-border);
		list-style: none;
	}
	li {
		display: grid;
		grid-template-columns: 12px minmax(0, 1fr) auto;
		align-items: center;
		gap: 2px 8px;
		padding: 9px 0;
		border-bottom: 1px solid var(--color-border);
	}
	li i {
		width: 12px;
		height: 12px;
		border-radius: var(--radius-xs);
	}
	.name {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.kind {
		margin-left: 8px;
		color: var(--color-text-muted);
		font-size: 13px;
	}
	.inside {
		margin-top: 4px;
		padding-left: 10px;
		border-left: 2px solid var(--color-border);
	}
	small {
		grid-column: 2 / -1;
		font-size: 13px;
		color: var(--color-text-muted);
	}
</style>
