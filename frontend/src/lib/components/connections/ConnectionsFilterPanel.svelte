<script lang="ts">
	import { modeName, conditionName, sampleStatus } from '$lib/utils/connectionsView';
	import { hasDimension } from '$lib/utils/connectionsView';
	import { engineName } from '$lib/utils/connectionsView';
	import { m } from '$lib/i18n';
	import { MonitorSmartphone, SlidersHorizontal, Columns3 } from 'lucide-svelte';
	import type { ConnectionsResponse } from '$lib/types';
	import {
		emptyFilters,
		defaults,
		columns,
		labels,
		routeName,
		type Filters,
		type View,
	} from '$lib/utils/connectionsView';
	let {
		filters,
		view,
		data,
		analytics = false,
		showClients,
		panel = $bindable(),
		toggleRail,
		filter,
		changeView,
	}: {
		filters: Filters;
		view: View;
		data: ConnectionsResponse | null;
		analytics?: boolean;
		showClients: boolean;
		panel: string;
		toggleRail: () => void;
		filter: (p: Partial<Filters>, delay?: boolean) => void;
		changeView: (p: Partial<View>) => void;
	} = $props();
	const flags = [
		'proxy',
		'vpn',
		'hideSystem',
		'hideTransport',
		'hideWait',
		'hidePanel',
		'active',
		'onlyFake',
		'onlyDirect',
	] as const;
	const names = $derived({
		proxy: m.ce_proxy(),
		vpn: m.cm_vpn(),
		hideSystem: m.co_hide_sys(),
		hideTransport: m.co_hide_vpn(),
		hideWait: m.cm_wait(),
		hidePanel: m.cm_panel(),
		active: m.cm_active(),
		onlyFake: m.rx_onlyfake(),
		onlyDirect: m.rx_onlydirect(),
	});
	let exact = $derived(!!data?.monitor?.scope);
	let routes = $derived(
		new Map([
			['all', m.diag_conn_filter_all()],
			[exact ? '@direct' : 'direct', routeName('@direct')],
			[exact ? '@local' : 'local', routeName('@local')],
			...(hasDimension(data?.monitor?.routing, 'outbound') || filters.routeKey === '@singbox' || !data?.monitor?.routing
				? [[exact ? '@singbox' : 'singbox', 'Sing-box'] as [string, string]]
				: []),
			...(exact && hasDimension(data?.monitor?.routing, 'outbound')
				? [['@sb-unknown', routeName('@sb-unknown')] as [string, string]]
				: []),
			...(exact
				? [['@estimated', m.cx_est()] as [string, string], ['@unknown', routeName('@unknown')] as [string, string]]
				: []),
			...(data?.monitor?.outbounds ?? [])
				.filter((b) => b.key !== '@other')
				.map((b): [string, string] => [b.key, routeName(b.key, b.label)]),
			...Object.entries(data?.tunnels ?? {})
				.filter(([k]) => !['@direct', '@local', '@singbox'].includes(k))
				.map(([k, t]): [string, string] => [exact ? 't:' + k : k, t.name || k]),
		]),
	);
	let chips = $derived.by(() => {
		const base = emptyFilters();
		return (Object.keys(base) as (keyof Filters)[])
			.filter((k) => base[k] !== filters[k])
			.map((k) => {
				const val = String(filters[k]);
				if (k === 'routeKey' || k === 'destinationKey')
					return {
						k,
						label:
							k === 'routeKey'
								? routes.get(val) || routeName(val, data?.tunnels[val.slice(2)]?.name)
								: val.replace(/^(ip|dns):/, ''),
						clear: () => filter({ [k]: '' }),
					};
				if (k === 'ruleKey' || k === 'selectionKey' || k === 'outboundKey') {
					const list =
						k === 'ruleKey'
							? data?.monitor?.rules
							: k === 'selectionKey'
								? data?.monitor?.selections
								: data?.monitor?.outbounds;
					const title = k === 'ruleKey' ? m.ce_rule() : k === 'selectionKey' ? m.ce_sel() : m.ce_out();
					return {
						k,
						label: title + ' · ' + (list?.find((b) => b.key === val)?.label || m.ce_un() + ' #' + val.slice(-6)),
						clear: () => filter({ [k]: '' }),
					};
				}
				if (k === 'engine' || k === 'groupId')
					return {
						k,
						label: k === 'engine' ? engineName(val) : data?.monitor?.groups?.find((g) => g.key === val)?.label || val,
						clear: () => filter({ [k]: '' }),
					};
				const label =
					k === 'tunnel'
						? routes.get(val)
						: k === 'state' && val === 'none'
							? m.cm_no_state()
							: k === 'clientKey'
								? data?.monitor?.clients.find((b) => b.key === val)?.label || val
								: k in names
									? names[k as keyof typeof names]
									: val;
				return {
					k,
					label: k === 'clientKey' && label !== val ? label + ' · ' + val : label || val,
					clear: () => filter({ [k]: base[k] }),
				};
			});
	});
	let invalid = $state('');
	function toggle(k: string) {
		panel = panel === k ? '' : k;
	}
</script>

<div class="cm-card">
	<div class="cm-line">
		{#if !analytics}<button aria-expanded={showClients} aria-label={m.cm_devices()} onclick={toggleRail}
				><MonitorSmartphone size={16} /><span class="cm-wide">{m.cm_devices()}</span></button
			>
		{/if}<input
			class="query"
			type="search"
			aria-label={m.cm_search()}
			placeholder={m.cm_search()}
			value={invalid || filters.search}
			aria-invalid={!!invalid}
			oninput={(e) => {
				const v = e.currentTarget.value;
				invalid = new TextEncoder().encode(v).length > 1024 ? v : '';
				if (!invalid) filter({ search: v }, true);
			}}
		/>
		{#if invalid}<small role="alert">{m.cx_invalid()} 1024</small>{/if}<button
			aria-expanded={panel === 'filters'}
			aria-label={m.cm_filters()}
			onclick={() => toggle('filters')}
			><SlidersHorizontal size={15} /><span class="cm-wide">{m.cm_filters()}</span>{chips.length || ''}</button
		>
		{#if !analytics}<button aria-expanded={panel === 'cols'} aria-label={m.cm_columns()} onclick={() => toggle('cols')}
				><Columns3 size={15} /><span class="cm-wide">{m.cm_columns()}</span></button
			>
		{/if}
	</div>
	{#if panel === 'filters'}
		<div class="cm-line cm-options">
			<label
				>{m.connections_col_route()}
				<select
					value={exact ? filters.routeKey || 'all' : filters.tunnel}
					onchange={(e) =>
						filter(
							exact
								? { routeKey: e.currentTarget.value === 'all' ? '' : e.currentTarget.value }
								: { tunnel: e.currentTarget.value },
						)}
					>{#if exact && filters.routeKey && !routes.has(filters.routeKey)}<option value={filters.routeKey}
							>{routeName(filters.routeKey)} · {filters.routeKey.slice(-6)}</option
						>{/if}{#each [...routes] as [k, v]}<option value={k}>{v}</option>{/each}</select
				></label
			>
			<label
				>{m.connections_filter_state()}
				<select value={filters.state} onchange={(e) => filter({ state: e.currentTarget.value })}>
					<option value="all">{m.diag_conn_filter_all()}</option>
					{#if data?.monitor}<option value="none">{m.cm_no_state()}</option>{/if}
					{#each ['ESTABLISHED', 'SYN_SENT', 'SYN_RECV', 'TIME_WAIT', 'FIN_WAIT', 'CLOSE_WAIT', 'LAST_ACK', 'CLOSE', 'UNREPLIED', 'ASSURED'] as s}<option
							>{s}</option
						>{/each}
				</select></label
			>
			{#if data?.monitor}
				{#each ['engine', 'groupId', 'mode', 'ruleKey', 'outboundKey', 'selectionKey'] as const as dim}
					{@const opts =
						(dim === 'engine'
							? data.monitor.engines
							: dim === 'mode'
								? data.monitor.modes
								: dim === 'ruleKey'
									? data.monitor.rules
									: dim === 'selectionKey'
										? data.monitor.selections
										: dim === 'outboundKey'
											? data.monitor.outbounds
											: data.monitor.groups
						)?.filter((b) => b.key !== '@other') ?? []}
					{#if opts.length || filters[dim]}
						<label
							>{dim === 'engine'
								? m.rx_engine()
								: dim === 'mode'
									? m.rx_mode()
									: dim === 'ruleKey'
										? m.ce_rule()
										: dim === 'selectionKey'
											? m.ce_sel()
											: dim === 'outboundKey'
												? m.ce_out()
												: m.rx_group()}
							<select value={filters[dim]} onchange={(e) => filter({ [dim]: e.currentTarget.value })}
								><option value="">{m.diag_conn_filter_all()}</option>
								{#each opts as b (b.key)}<option value={b.key}
										>{dim === 'engine'
											? engineName(b.key)
											: dim === 'mode'
												? modeName(b.key)
												: dim === 'ruleKey'
													? conditionName(b.label)
													: b.label || b.key} ({b.count})</option
									>{/each}
								{#if filters[dim] && !opts.some((b) => b.key === filters[dim])}<option value={filters[dim]}
										>{filters[dim]}</option
									>{/if}
							</select></label
						>
					{/if}{/each}
				{#each flags.filter((k) => hasDimension(data?.monitor?.routing, k) || filters[k]) as k}
					<label
						><input
							type="checkbox"
							checked={filters[k]}
							disabled={!filters[k] &&
								((k === 'hidePanel' && !data.monitor.panel) ||
									(k === 'active' && (!data.monitor.interval || !data.monitor.accounting)))}
							onchange={() => filter({ [k]: !filters[k] })}
						/>{names[k]}</label
					>
				{/each}
				{#if !data.monitor.interval}<small>{sampleStatus(data.monitor.rateReason)}</small>{/if}
			{/if}
		</div>
	{:else if panel === 'cols'}
		<div class="cm-line cm-options">
			{#each columns.filter((k) => hasDimension(data?.monitor?.routing, k)) as k}<label
					><input
						type="checkbox"
						checked={view.cols.includes(k)}
						disabled={k === 'dst'}
						onchange={(e) =>
							changeView({ cols: e.currentTarget.checked ? [...view.cols, k] : view.cols.filter((v) => v !== k) })}
					/>{labels()[k]}</label
				>{/each}
			<button onclick={() => changeView(defaults())}>{m.cm_reset()}</button>
		</div>
	{/if}
	{#if chips.length}<div class="cm-line cm-options">
			{#each chips as chip (chip.k)}<button class="chip cm-filter-chip" onclick={chip.clear}>{chip.label} ×</button>{/each}<button
				onclick={() => {
					invalid = '';
					filter(emptyFilters());
				}}>{m.cm_clear()}</button
			>
		</div>{/if}
</div>

<style>
	.query {
		flex: 1;
		min-width: 80px;
		width: 0;
	}
	.cm-filter-chip {
		overflow-wrap: anywhere;
		white-space: normal;
		max-width: 100%;
	}
</style>
