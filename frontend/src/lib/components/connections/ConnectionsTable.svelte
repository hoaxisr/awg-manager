<script lang="ts">
	import { modeName, conditionName } from '$lib/utils/connectionsView';
	import type { ConntrackConnection as Flow, ConnectionsPagination } from '$lib/types';
	import { m } from '$lib/i18n';
	import { formatBytes } from '$lib/utils/format';
	import { X, ChevronRight, ChevronDown } from 'lucide-svelte';
	import {
		engineName,
		connKey,
		groupConnections,
		labels,
		defaults,
		endpoint,
		canReset,
		routeName,
		routeColor,
		routeKey,
		originLabel,
		isRouter,
		type Group,
		type Column,
	} from '$lib/utils/connectionsView';
	interface Props {
		connections: Flow[];
		group: Group;
		pagination: ConnectionsPagination;
		selectedKey: string | null;
		sortBy: Column | '';
		sortDir: 'asc' | 'desc';
		onSortChange: (col: Column) => void;
		onPageChange: (offset: number) => void;
		onSelect: (key: string) => void;
		onKill: (conn: Flow) => void;
		showSkeleton?: boolean;
		interval?: number;
		cols?: Column[];
		disabled?: boolean;
		empty?: string;
	}
	let {
		connections,
		group,
		pagination: p,
		selectedKey,
		sortBy,
		sortDir,
		onSortChange,
		onPageChange,
		onSelect,
		onKill,
		showSkeleton = false,
		interval = 0,
		cols = defaults().cols,
		disabled = false,
		empty,
	}: Props = $props();
	let visible = $derived(
		cols.filter((k) => k === sortBy || !((group === 'client' && k === 'src') || (group === 'route' && k === 'iface'))),
	);
	let groups = $derived(group === 'none' ? [] : groupConnections(connections, group));
	let folded = $state<Record<string, boolean>>({});
	$effect(() => {
		const keys = groups.map((g) => group + g.key);
		for (const k in folded) if (!keys.includes(k)) delete folded[k];
	});
	function fold(v: boolean) {
		folded = v ? Object.fromEntries(groups.map((g) => [group + g.key, true])) : {};
	}
	function keyed(rows: Flow[]) {
		const seen = new Map<string, number>();
		return rows.map((c) => {
			const key = c.flowId || connKey(c),
				i = seen.get(key) ?? 0;
			seen.set(key, i + 1);
			return { c, key, id: key + '#' + i };
		});
	}
	const sizes = {
		proto: '68px',
		dst: 'minmax(145px,2fr)',
		src: 'minmax(140px,1.5fr)',
		iface: 'minmax(100px,1.3fr)',
		state: '108px',
		bytes: '105px',
		bytesIn: '100px',
		bytesOut: '100px',
		packets: '88px',
		engine: '130px',
		domain: '165px',
		fakeIp: '130px',
		realIp: '130px',
		fircGroup: '140px',
		rule: '190px',
		outbound: '140px',
		selection: '140px',
		inRate: '125px',
		outRate: '125px',
		rate: '110px',
	};
	let names = $derived(labels());
	function isProxy(c: Flow) {
		return ['http', 'mixed', 'socks'].includes(c.mode || '');
	}
	function destination(c: Flow) {
		return isProxy(c) ? c.domain || c.targetIP || m.ce_un() : endpoint(c.dst, c.dstPort);
	}
	function listener(c: Flow) {
		return isProxy(c) ? m.cx_listener() + ' · ' + endpoint(c.dst, c.dstPort) : '';
	}
</script>

{#snippet rows(items: Flow[])}
	{#each keyed(items) as { c, key, id } (id)}
		<div class="row" class:selected={selectedKey === key}>
			<button
				type="button"
				class="open-flow"
				aria-label={[
					m.cx_select(),
					endpoint(c.src, c.srcPort),
					'→',
					destination(c),
					...(isProxy(c) ? ['·', listener(c)] : []),
				].join(' ')}
				aria-pressed={selectedKey === key}
				onclick={() => onSelect(key)}
			></button>
			{#each visible as k (k)}
				<span
					class={k}
					data-label={names[k]}
					title={k === 'rate'
						? interval
							? m.cm_interval({ seconds: Math.round(interval) })
							: m.cm_pending()
						: undefined}
					class:num={['bytes', 'bytesIn', 'bytesOut', 'packets', 'rate'].includes(k)}
				>
					{#if k === 'proto'}<b class:udp={c.protocol === 'udp'}>{c.protocol.toUpperCase()}</b>
					{:else if k === 'src'}{originLabel(c)} {endpoint(c.src, c.srcPort)}
					{:else if k === 'dst'}
						{#if isProxy(c)}{destination(c)}<small>{listener(c)}</small>
						{:else}{destination(c)}{#if c.domain && !visible.includes('domain')}<small>{c.domain}</small
								>{/if}{/if}
						{#if !visible.includes('src') && isRouter(c)}<small>{originLabel(c)}</small
							>{/if}{#if group === 'client'}<small> ← {endpoint(c.src, c.srcPort)}</small>{/if}
						{#if c.fircGroup && !visible.includes('fircGroup')}<small class="firc">{c.fircGroup}</small>{/if}
					{:else if k === 'iface'}<i style:background={routeColor(routeKey(c))}></i>{routeName(
							routeKey(c),
							c.outbound || c.tunnelName,
						)}{#if c.interface && c.interface !== routeName(routeKey(c), c.outbound || c.tunnelName)}<small
								title={c.routeSource === 'router_route' ? m.co_route() : undefined}
								>{c.routeSource === 'router_route' ? '≈ ' : ''}{c.interface}</small
							>{/if}
						{#if c.ruleLabel && !visible.includes('rule')}<small>{conditionName(c.ruleLabel)}</small
							>{/if}{:else if k === 'state'}<span class:ok={c.state === 'ESTABLISHED'}>{c.state || '—'}</span>
					{:else if k === 'engine'}{engineName(c.engine || 'unknown')}{#if c.mode}<small>{modeName(c.mode)}</small>{/if}
					{:else if k === 'rule'}{conditionName(c.ruleLabel)}
					{:else if k === 'selection' || k === 'outbound'}{c[k] || '—'}
					{:else if k === 'fircGroup' || k === 'domain' || k === 'fakeIp' || k === 'realIp'}{c[k] || '—'}
					{:else if k === 'inRate' || k === 'outRate'}{c[k] == null ? '—' : formatBytes(c[k] ?? 0) + m.cm_sec()}
					{:else if k === 'packets'}{c.counted === false ? '—' : c.packets}
					{:else if k === 'rate'}{c.rate == null ? '—' : formatBytes(c.rate) + m.cm_sec()}
					{:else}{c.counted === false ? '—' : formatBytes(c[k])}{/if}
				</span>
			{/each}
			{#if canReset(c)}<button
					class="kill-btn"
					{disabled}
					title={m.connections_kill()}
					aria-label={m.connections_kill()}
					onclick={(e) => {
						e.stopPropagation();
						onKill(c);
					}}><X size={14} /></button
				>{/if}
		</div>
	{/each}
{/snippet}
{#snippet pager()}
	{#if p.total > p.limit}
		<div class="cm-line">
			<button disabled={!p.offset} onclick={() => onPageChange(Math.max(0, p.offset - p.limit))}
				>← {m.common_back()}</button
			>
			{m.connections_page({ page: Math.floor(p.offset / p.limit) + 1, pages: Math.ceil(p.total / p.limit) })}
			<button disabled={p.offset + p.limit >= p.total} onclick={() => onPageChange(p.offset + p.limit)}
				>{m.connections_next()} →</button
			>
		</div>
	{/if}
{/snippet}
<div class="cm-card gridbox">
	{#if showSkeleton}<div class="cm-table-placeholder" role="status">
			{m.cm_loading()}{#each [1, 2, 3, 4] as n}<div class="skel" style:width={100 - n * 6 + '%'}></div>{/each}
		</div>
	{:else if !connections.length}<div class="cm-table-placeholder">{empty ?? m.connections_empty()}</div>
	{:else}
		<div class="cm-line">
			{@render pager()}
			{#if groups.length}<button class="cm-push" onclick={() => fold(!Object.keys(folded).length)}
					>{Object.keys(folded).length ? m.cm_unfold() : m.cm_fold()}</button
				>{/if}
		</div>
		<div class="scroll" style:--grid={visible.map((k) => sizes[k]).join(' ') + ' 32px'}>
			<div class="inner">
				<div class="heads">
					{#each visible as k (k)}<button onclick={() => onSortChange(k)}
							>{names[k]} {k === sortBy ? (sortDir === 'asc' ? '↑' : '↓') : ''}</button
						>{/each}
				</div>
				{#if group === 'none'}{@render rows(connections)}
				{:else}
					{#each groups as g (g.key)}
						{@const k = group + g.key}
						<button
							class="gh"
							aria-expanded={!folded[k]}
							onclick={() => {
								if (folded[k]) delete folded[k];
								else folded[k] = true;
							}}
						>
							{#if folded[k]}<ChevronRight size={14} />{:else}<ChevronDown size={14} />{/if}
							<strong>{g.name}</strong> <small>{g.sub}</small> · {g.conns.length}
							{#if g.conns.some((c) => c.counted === false) && g.conns.some((c) => c.counted)}<small
									>{m.cx_mixed()}</small
								>{/if}
							<small class="cm-push"
								>{g.conns.every((c) => c.counted === false)
									? '—'
									: '↓ ' + formatBytes(g.bytesIn) + '  ↑ ' + formatBytes(g.bytesOut)}</small
							>
						</button>
						{#if !folded[k]}{@render rows(g.conns)}{/if}
					{/each}
				{/if}
			</div>
		</div>
		{@render pager()}
	{/if}
</div>

<style>
	.gridbox {
		padding: 0;
		overflow: hidden;
	}
	.gridbox > .cm-line:not(:empty) {
		padding: 6px 10px;
	}
	.scroll {
		overflow: auto;
	}
	.inner {
		width: 100%;
		min-width: min-content;
	}
	.row,
	.heads {
		display: grid;
		grid-template-columns: var(--grid);
		align-items: center;
		padding: 5px 10px;
		gap: 6px;
		font-size: 12px;
	}
	.row {
		border-top: 1px solid var(--color-border);
		cursor: pointer;
		min-height: 39px;
	}
	.row:hover,
	.row.selected {
		background: var(--color-bg-hover);
	}
	.row {
		position: relative;
	}
	.row .open-flow {
		position: absolute;
		inset: 0;
		width: 100%;
		height: 100%;
		padding: 0;
		border: 0;
		background: transparent;
		cursor: pointer;
	}
	.row .kill-btn {
		position: relative;
		z-index: 1;
	}
	.row:focus-within {
		outline: 2px solid var(--color-accent);
		outline-offset: -2px;
	}
	.row > span,
	.gh strong {
		overflow-wrap: anywhere;
		min-width: 0;
	}
	.row small {
		display: block;
	}
	.row .firc,
	.bytesIn {
		color: var(--color-accent);
	}
	.row b {
		color: var(--color-accent);
		font-size: 10px;
		background: var(--color-accent-tint);
		padding: 3px 5px;
		border-radius: 4px;
	}
	.row .udp {
		color: var(--color-warning);
		background: var(--color-warning-tint);
	}
	.ok,
	.bytesOut {
		color: var(--color-success);
	}
	.state {
		font-size: 11px;
	}
	.num {
		font-variant-numeric: tabular-nums;
	}
	.heads button,
	.row .kill-btn,
	.inner .gh {
		border: none;
		background: none;
		padding: 0;
		justify-content: flex-start;
		font-size: 12px;
	}
	.row .kill-btn {
		justify-content: center;
		color: var(--color-text-muted);
	}
	.row .kill-btn:hover {
		color: var(--color-error);
	}
	.inner .gh {
		width: 100%;
		padding: 7px 12px;
		border-radius: 0;
		text-align: left;
		background: var(--color-bg-tertiary);
		flex-wrap: wrap;
	}
	.skel {
		height: 20px;
		margin-top: 12px;
		background: var(--color-bg-tertiary);
		border-radius: 3px;
	}
	.cm-table-placeholder {
		padding: 38px;
		text-align: center;
	}
	@media (max-width: 700px) {
		.heads {
			display: none;
		}
		.inner {
			min-width: 0;
		}
		.row {
			display: flex;
			flex-wrap: wrap;
			position: relative;
			padding: 12px 40px 12px 12px;
			gap: 8px 12px;
		}
		.row .dst,
		.row .src {
			width: 100%;
		}
		.row .kill-btn {
			position: absolute;
			right: 4px;
			top: 6px;
			width: 32px;
		}
		.row > span:not(.src):not(.dst):not(.bytesIn):not(.bytesOut)::before {
			content: attr(data-label) ' · ';
			opacity: 0.72;
		}
		.bytesIn:before {
			content: '↓ ';
		}
		.bytesOut:before {
			content: '↑ ';
		}
		.gh small {
			font-size: 10px;
		}
	}
</style>
