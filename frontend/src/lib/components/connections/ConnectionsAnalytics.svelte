<script lang="ts">
	import { conditionName } from '$lib/utils/connectionsView';
	import { hasDimension } from '$lib/utils/connectionsView';
	import { m } from '$lib/i18n';
	import type { FlowTotals, FlowRank, ConnectionsResponse } from '$lib/types';
	import { formatBytesLocale as fmt } from '$lib/utils/format';
	import {
		dimensions,
		measures,
		routeName,
		routeColor,
		engineName,
		type Dimension,
		type Measure,
	} from '$lib/utils/connectionsView';
	import { ChevronRight } from 'lucide-svelte';
	let {
		data,
		dimension,
		metric,
		disabled,
		onchoose,
		onpick,
		onpage,
	}: {
		data: ConnectionsResponse | null;
		dimension: Dimension;
		metric: Measure;
		disabled: boolean;
		onchoose: (dim: Dimension, m: Measure) => void;
		onpick: (key: string) => void;
		onpage: (n: number) => void;
	} = $props();
	let titles = $derived({
		route: m.ca_routes(),
		client: m.ca_clients(),
		destination: m.ca_targets(),
		engine: m.ca_engines(),
		group: m.ca_groups(),
		rule: m.ce_rule(),
		selection: data?.monitor?.routing?.autoOnly ? m.ce_auto() : m.ce_sel(),
		outbound: m.ce_out(),
	});
	let labels = $derived({
		count: m.ca_connections(),
		bytesIn: '↓ ' + m.cm_received(),
		bytesOut: '↑ ' + m.cm_sent(),
		bytes: m.ca_volume(),
	});
	let a = $derived(data?.monitor?.analytics),
		scope = $derived(data?.monitor?.scope);
	function value(b: FlowTotals, k: Measure) {
		return k === 'bytes' ? b.bytesIn + b.bytesOut : b[k];
	}
	function display(b: FlowTotals, k: Measure) {
		return k === 'count' ? String(b.count) : b.counted ? fmt(value(b, k)) : '—';
	}
	function name(b: FlowRank) {
		switch (dimension) {
			case 'route':
				return routeName(b.key, b.label);
			case 'engine':
				return engineName(b.key);
			case 'rule':
				return conditionName(b.label);
			case 'outbound':
			case 'selection':
				return b.label || m.ce_un();
			case 'group':
				return b.label && b.label !== b.key ? b.label : m.ca_unnamed() + ' · ' + b.key;
			case 'destination':
				return (b.fake ? 'FakeIP · ' : '') + b.key.replace(/^(ip|dns):/, '');
			case 'client':
				return [b.label, b.multiple ? m.ca_multi() : b.address, b.multiple || !b.address ? b.key : '']
					.filter(Boolean)
					.join(' · ');
		}
	}
	function share(b: FlowTotals) {
		return a && value(a, metric) ? (value(b, metric) * 100) / value(a, metric) : 0;
	}
	function percent(b: FlowTotals) {
		if (!a || !value(a, metric) || (metric !== 'count' && !b.counted)) return '—';
		const v = share(b);
		return v > 0 && v < 0.1 ? m.ca_small() : v.toLocaleString(undefined, { maximumFractionDigits: 1 }) + '%';
	}
	let entries = $derived(
		(a?.items ?? []).map((b) => ({
			b,
			color: routeColor(dimension === 'route' ? b.key : dimension + ':' + b.key),
		})),
	);
	let gradient = $derived.by(() => {
		if (!a || !value(a, metric)) return 'var(--color-border)';
		let p = 0;
		const segments = entries.map(({ b, color }) => {
			const from = p;
			p += share(b);
			return color + ' ' + from + '% ' + p + '%';
		});
		if (a.other) segments.push(routeColor('@other') + ' ' + p + '% 100%');
		return 'conic-gradient(' + segments.join(',') + ')';
	});
</script>

<section class="cm-card analytics">
	<div class="cm-line dims">
		{#each dimensions.filter((k) => hasDimension(data?.monitor?.routing, k)) as d}<button
				aria-pressed={dimension === d}
				onclick={() => onchoose(d, metric)}>{titles[d]}</button
			>{/each}
	</div>
	{#if a && scope && data && a.dimension === dimension && a.metric === metric}
		<div class="measures">
			{#each measures as k}
				<button
					title={k === 'count' ? m.ca_help() : m.ca_bytes()}
					disabled={k !== 'count' && !a.counted}
					aria-pressed={metric === k}
					onclick={() => onchoose(dimension, k)}>{labels[k]}<strong>{display(a, k)}</strong></button
				>
			{/each}
		</div>
		<div class="cm-line coverage">
			{m.ca_selected()} · {m.ca_of({ n: scope.count, total: data.stats.total })}
			{#if ['rule', 'selection', 'outbound'].includes(dimension)}<span
					>{m.ce_known()} · {m.ca_of({ n: a.count, total: a.eligible ?? scope.count })} Sing-box</span
				>{/if}{#if dimension === 'group'}<span
					>{m.ca_grouped()} · {m.ca_of({ n: a.count, total: scope.count })}</span
				>{/if}
			{#if a.count && !a.counted}<span>{m.cm_unavailable()}</span>{:else if a.counted < a.count}<span
					>{m.ca_known({ n: a.counted, total: a.count })}</span
				>{/if}
		</div>
		{#if a.count}
			<div class="plot">
				<div class="ring" style:background={gradient} aria-hidden="true">
					<div><strong>{display(a, metric)}</strong>{labels[metric]}</div>
				</div>
				<div class="ranking">
					<div class="rank headings">
						<span>{titles[dimension]}</span><span class="track"></span><span>{labels[metric]}</span><span
							>{m.ca_share()}</span
						><span></span>
					</div>
					{#each entries as { b, color } (b.key)}
						<button class="rank" {disabled} onclick={() => onpick(b.key)} title={name(b) + ' · ' + b.key}>
							<span><i style:background={color}></i>{name(b)}</span><span class="track"
								><em style:background={color} style:width={share(b) + '%'}></em></span
							>
							<b>{display(b, metric)}</b><small>{percent(b)}</small><ChevronRight size={15} />
						</button>
					{/each}
					{#if a.other}
						<div class="rank">
							<span><i style:background={routeColor('@other')}></i>{m.ca_other()}</span><span class="track"
								><em style:background={routeColor('@other')} style:width={share(a.other) + '%'}></em></span
							><b>{display(a.other, metric)}</b><small>{percent(a.other)}</small><span></span>
						</div>
						<div class="cm-line pages">
							<button disabled={disabled || !a.offset} onclick={() => onpage(a.offset - 10)}>{m.ca_prev()}</button>
							{a.offset + 1}–{a.offset + a.items.length} / {a.unique}
							<button
								disabled={disabled || a.offset + a.items.length >= a.unique}
								onclick={() => onpage(a.offset + 10)}>{m.ca_next()}</button
							>
						</div>
					{/if}
				</div>
			</div>
			<p>{m.ca_open()}</p>
		{:else}<p>
				{['rule', 'outbound', 'selection'].includes(dimension) && a.eligible ? m.ce_na() : m.ca_empty()}
			</p>{/if}
	{:else}<p>{m.cm_loading()}</p>{/if}
</section>

<style>
	.analytics {
		padding: 0 20px 14px;
	}
	.dims {
		border-bottom: 1px solid var(--color-border);
		margin-bottom: 16px;
		gap: 2px;
	}
	.dims button {
		border: 0;
		border-bottom: 3px solid transparent;
		padding: 13px;
		border-radius: 0;
	}
	.dims button[aria-pressed='true'] {
		border-bottom-color: var(--color-accent);
		color: var(--color-accent);
	}
	.measures {
		display: grid;
		grid-template-columns: repeat(4, minmax(0, 1fr));
		gap: 10px;
	}
	.measures button {
		padding: 13px;
		align-items: flex-start;
		display: flex;
		flex-direction: column;
		white-space: normal;
		overflow-wrap: anywhere;
	}
	.measures strong {
		font-size: 19px;
	}
	.coverage,
	p,
	.headings {
		font-size: 13px;
		color: var(--color-text-secondary);
		margin: 14px 0;
	}
	.coverage {
		gap: 16px;
	}
	.plot {
		display: grid;
		grid-template-columns: minmax(0, 1fr) minmax(0, 2.2fr);
		align-items: center;
		gap: 18px;
		min-height: 265px;
	}
	.ring {
		justify-self: center;
		display: grid;
		place-items: center;
		width: min(92%, 244px);
		aspect-ratio: 1;
		border-radius: 50%;
	}
	.ring div {
		background: var(--color-bg-secondary);
		width: 74%;
		height: 74%;
		display: flex;
		align-items: center;
		justify-content: center;
		text-align: center;
		flex-direction: column;
		border-radius: 50%;
		gap: 6px;
		overflow-wrap: anywhere;
	}
	.ring strong {
		font-size: clamp(16px, 1.45vw, 22px);
	}
	.rank {
		width: 100%;
		display: grid;
		grid-template-columns: minmax(130px, 1.3fr) minmax(20px, 1fr) 100px 64px 16px;
		gap: 10px;
		text-align: right;
		align-items: center;
		padding: 13px 6px;
		border: 0;
		border-bottom: 1px solid var(--color-border);
		border-radius: 0;
		white-space: normal;
		overflow-wrap: anywhere;
	}
	.rank > :first-child {
		text-align: left;
	}
	.rank i {
		display: inline-block;
		width: 9px;
		height: 9px;
		border-radius: 50%;
		margin-right: 8px;
	}
	.track {
		background: var(--color-border);
		border-radius: 8px;
		height: 8px;
	}
	.headings .track {
		visibility: hidden;
	}
	.headings {
		margin: 0;
		font-size: 12px;
	}
	.track em {
		display: block;
		border-radius: 8px;
		height: 100%;
	}
	.pages {
		margin-top: 12px;
		justify-content: center;
	}
	p {
		border-top: 1px solid var(--color-border);
		padding-top: 14px;
		margin-bottom: 0;
	}
	@media (max-width: 1100px) {
		.plot {
			grid-template-columns: 1fr;
		}
		.ring {
			width: 180px;
		}
	}
	@media (max-width: 700px) {
		.analytics {
			padding: 0 9px 10px;
		}
		.dims button {
			padding: 8px;
		}
		.measures {
			grid-template-columns: repeat(2, minmax(0, 1fr));
		}
		.measures button {
			padding: 8px;
		}
		.measures strong {
			font-size: 16px;
		}
		.rank {
			grid-template-columns: minmax(0, 1fr) 77px 48px 12px;
			font-size: 12px;
			gap: 4px;
			padding: 12px 0;
		}
		.track {
			display: none;
		}
	}
</style>
