<script lang="ts">
	import { hasDimension } from '$lib/utils/connectionsView';
	import { m } from '$lib/i18n';
	import type { ConnectionsResponse } from '$lib/types';
	import {
		groupModes,
		labels,
		type Filters,
		type View,
		type Column,
		type Group,
	} from '$lib/utils/connectionsView';
	let {
		filters,
		view,
		data,
		filter,
		changeView,
		sortBy,
	}: {
		filters: Filters;
		view: View;
		data: ConnectionsResponse | null;
		filter: (p: Partial<Filters>) => void;
		changeView: (p: Partial<View>) => void;
		sortBy: (c: Column) => void;
	} = $props();
	let modes = $derived({
		none: m.connections_group_none(),
		client: m.connections_group_client(),
		host: m.connections_group_host(),
		route: m.cm_route(),
		engine: m.rx_byengine(),
		fircGroup: m.rx_bygroup(),
		rule: m.ce_byrule(),
		selection: data?.monitor?.routing?.autoOnly ? m.ce_byauto() : m.ce_bysel(),
		outbound: m.ce_byout(),
	});
	let p = $derived(data?.pagination);
</script>

<div class="cm-line">
	{#each ['all', 'tcp', 'udp', 'icmp'] as const as k}
		<button aria-pressed={filters.protocol === k} onclick={() => filter({ protocol: k })}
			>{k === 'all' ? m.diag_conn_filter_all() : k.toUpperCase()}
			{#if !data?.monitor?.scope}{k === 'all' ? data?.stats.total : data?.stats.protocols[k]}{/if}</button
		>
	{/each}
	<label class="cm-push"
		>{m.connections_group_label()}
		<select value={view.group} onchange={(e) => changeView({ group: e.currentTarget.value as Group })}
			>{#each groupModes.filter((k) => hasDimension(data?.monitor?.routing, k)) as k}<option value={k}
					>{modes[k]}</option
				>{/each}</select
		></label
	>
	<select aria-label={m.cm_sort()} value={view.sort} onchange={(e) => sortBy(e.currentTarget.value as Column)}
		>{#each view.cols.filter((k) => hasDimension(data?.monitor?.routing, k)) as k}<option value={k}
				>{labels()[k]}</option
			>{/each}</select
	>
	<button aria-label={m.cm_dir()} onclick={() => sortBy(view.sort)}>{view.dir === 'asc' ? '↑' : '↓'}</button>
</div>
{#if p && data}<div class="cm-line">
		<strong>{m.cm_found({ count: p.total, total: data.stats.total })}</strong>
		{#if p.total > p.limit}<small>{m.cm_shown({ from: p.offset + 1, to: p.offset + p.returned })}</small
			>{#if view.group !== 'none'}<small>{m.cm_page()}</small>{/if}{/if}
	</div>{/if}
