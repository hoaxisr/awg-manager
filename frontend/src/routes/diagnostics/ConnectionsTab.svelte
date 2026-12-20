<script lang="ts">
	import { modeName, hasDimension, hostKey, reconcile, sampleStatus } from '$lib/utils/connectionsView';
	import { getContext, onMount, untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import { PageHeader } from '$lib/components/layout';
	import { ConfirmModal } from '$lib/components/ui';
	import { Pause, Play, RefreshCw, ChartNoAxesColumn } from 'lucide-svelte';
	import { startVisiblePoll } from '$lib/utils/visiblePoll';
	import type { ConnectionsResponse, ConntrackConnection } from '$lib/types';
	import {
		connKey,
		defaults,
		normalizeView,
		emptyFilters,
		patchFilters,
		endpoint,
		canReset,
		filterRoute,
		routeKey,
		type Dimension,
		type Measure,
		type Filters,
		type Column,
		type View,
	} from '$lib/utils/connectionsView';
	import {
		ConnectionsTable,
		ConnectionsTotalsBar,
		ConnectionsAnalytics,
		ConnectionsFilterPanel,
		ConnectionsGroupBar,
		ConnectionDetailsPanel,
	} from '$lib/components/connections';
	import Devices from '$lib/components/connections/ConnectionsDevicesPanel.svelte';
	import Drawer from '$lib/components/connections/MonitorDrawer.svelte';
	import '$lib/components/connections/monitor.css';

	let { title = m.diag_tab_connections() }: { title?: string } = $props();
	const hasPageHeader = getContext<boolean | undefined>('awgm:diagnostics-page-header') === true;
	const storageKey = 'awgm.connections.view.v1';
	const limit = 200;
	let view = $state<View>(defaults()),
		filters = $state(emptyFilters()),
		data = $state<ConnectionsResponse | null>(null);
	let savingRule = $state(false),
		pendingAt = 0;
	let paused = $state(false),
		loading = $state(true),
		failed = $state(false),
		dirty = $state(false),
		busy = $state(false);
	let mobile = $state(false),
		sheet = $state(false),
		ready = $state(false),
		panel = $state('');
	let offset = $state(0),
		clientOffset = $state(0),
		clientSearch = $state('');
	let selection = $state<ConntrackConnection | null>(null),
		pending = $state<ConntrackConnection | null>(null);
	let analytics = $state(false),
		rankOffset = $state(0),
		savedTop = 0;
	function switchMode(next: boolean) {
		if (next === analytics || pending || busy) return;
		if (next) savedTop = window.scrollY;
		analytics = next;
		sheet = false;
		panel = '';
		selection = null;
		schedule();
	}
	function choose(d: Dimension, k: Measure) {
		view.dimension = d;
		view.metric = k;
		rankOffset = 0;
		schedule();
	}
	function pickRank(key: string) {
		if (!current) return;
		const field = {
			route: 'routeKey',
			client: 'clientKey',
			destination: 'destinationKey',
			engine: 'engine',
			group: 'groupId',
			rule: 'ruleKey',
			outbound: 'outboundKey',
			selection: 'selectionKey',
		}[view.dimension];
		analytics = false;
		panel = '';
		filter({ [field]: key });
		window.scrollTo(0, 0);
	}
	function pickRoute(kind: 'route', key: string) {
		if (!current) return;
		if (!monitor?.scope) {
			bucket(kind, key);
			return;
		}
		if (key === '@other') {
			view.dimension = 'route';
			view.metric = 'count';
			rankOffset = 0;
			switchMode(true);
			return;
		}
		filter({ routeKey: filters.routeKey === key ? '' : key });
	}

	let seq = 0,
		controller: AbortController | undefined,
		stop: (() => void) | undefined,
		timer: ReturnType<typeof setTimeout> | undefined;
	let alive = false;
	let showClients = $derived(!analytics && (mobile ? sheet : view.rail));
	let profile = $state(''),
		changed = $state(false);
	function sameFlow(a: ConntrackConnection, b: ConntrackConnection) {
		return connKey(a) === connKey(b) && a.bytesIn >= b.bytesIn && a.bytesOut >= b.bytesOut;
	}
	function findSelected(rows: ConntrackConnection[], previous: ConntrackConnection) {
		if (previous.flowId) {
			const exact = rows.find((c) => c.flowId === previous.flowId);
			if (exact) return exact;
		}
		const matches = rows.filter((c) => sameFlow(c, previous));
		return matches.length === 1 ? matches[0] : undefined;
	}
	let monitor = $derived(data?.monitor);
	let selected = $derived(selection && data ? findSelected(data.connections, selection) : undefined);
	const legacy = $derived(!!data && !monitor);
	const current = $derived(!dirty && !failed && !loading && !busy);
	$effect(() => {
		if (ready) {
			const saved = JSON.stringify(view);
			try {
				if (profile) localStorage.setItem(storageKey + '.' + profile, saved);
			} catch {
				/* optional */
			}
		}
	});
	function cancel() {
		seq++;
		controller?.abort();
		clearTimeout(timer);
		timer = undefined;
		loading = false;
	}
	async function load(repair = true): Promise<void> {
		if (!alive || busy || savingRule) return;
		cancel();
		const id = seq;
		controller = new AbortController();
		loading = true;
		try {
			const result = await api.getConnections(
				{
					...filters,
					...(monitor?.routing
						? {
								vpn: false,
								onlyDirect: false,
								exitType: filters.proxy ? 'proxy' : filters.onlyDirect ? 'direct' : filters.vpn ? 'vpn' : '',
							}
						: {}),
					monitor: true,
					presentation: analytics ? 'analytics' : 'monitor',
					...(analytics ? { dimension: view.dimension, metric: view.metric, rankOffset } : {}),
					clients: showClients,
					clientOffset: analytics ? 0 : clientOffset,
					clientSearch: analytics ? '' : clientSearch,
					offset: analytics ? 0 : offset,
					limit: analytics ? 1 : limit,
					sortBy: view.sort,
					sortDir: view.dir,
				},
				controller.signal,
			);
			if (id !== seq || !alive) return;
			if (repair && !analytics) {
				const last = Math.max(0, Math.ceil(result.pagination.total / limit) - 1) * limit;
				const lastSource = Math.max(0, Math.ceil((result.monitor?.matches ?? 0) / 50) - 1) * 50;
				if (offset > last || clientOffset > lastSource) {
					offset = Math.min(offset, last);
					clientOffset = Math.min(clientOffset, lastSource);
					return load(false);
				}
			}
			if (!result.monitor && !['src', 'dst', 'bytes', 'state', 'iface', 'proto'].includes(view.sort)) {
				view.sort = 'bytes';
				if (!view.cols.includes('bytes')) view.cols.push('bytes');
				if (repair) return load(false);
			}
			if (analytics && !result.monitor?.analytics) {
				analytics = false;
				return load(false);
			}
			const r = result.monitor?.routing;
			const next = r ? [r.active || 'off', r.mode].join('.') : 'legacy';
			if (next !== profile) {
				const previous = profile;
				profile = next;
				let saved: View | undefined;
				try {
					const raw = localStorage.getItem(storageKey + '.' + profile);
					if (raw) saved = normalizeView(JSON.parse(raw));
				} catch {
					/* optional */
				}
				if (previous || saved) {
					changed = !!previous;
					filters = reconcile(filters, r);
					selection = null;
					pending = null;
					view = saved ?? defaults();
					offset = clientOffset = rankOffset = 0;
					data = result;
					dirty = true;
					return load(false);
				}
			}

			if (!hasDimension(r, view.group)) view.group = 'none';
			if (!hasDimension(r, view.sort)) {
				view.sort = view.cols.includes('bytesIn') ? 'bytesIn' : 'dst';
				offset = 0;
				return load(false);
			}
			if (!hasDimension(r, view.dimension)) {
				view.dimension = 'route';
				rankOffset = 0;
				if (analytics) return load(false);
			}
			if (analytics) rankOffset = result.monitor?.analytics?.offset ?? 0;
			data = result;
			if (!analytics && savedTop) {
				const y = savedTop;
				savedTop = 0;
				requestAnimationFrame(() => {
					if (alive && !analytics && seq === id) window.scrollTo(0, y);
				});
			}
			if (selection) {
				selection = findSelected(result.connections, selection) ?? selection;
			}
			failed = false;
			dirty = false;
		} catch {
			if (id === seq) failed = true;
		} finally {
			if (id === seq) loading = false;
		}
	}
	function schedule(delay = false) {
		cancel();
		dirty = true;
		if (delay) {
			timer = setTimeout(() => {
				timer = undefined;
				void load();
			}, 300);
		} else void load();
	}
	function filter(patch: Partial<Filters>, delay = false) {
		filters = patchFilters(filters, patch);
		rankOffset = 0;
		savedTop = 0;
		offset = 0;
		selection = null;
		schedule(delay);
	}
	function changeView(patch: Partial<View>) {
		const prev = view;
		view = normalizeView({ ...view, ...patch });
		if (prev.sort !== view.sort || prev.dir !== view.dir) {
			offset = 0;
			schedule();
		} else if (prev.rail !== view.rail && showClients) schedule();
	}
	function sortBy(col: Column) {
		changeView({
			sort: col,
			dir:
				view.sort === col
					? view.dir === 'desc'
						? 'asc'
						: 'desc'
					: ['bytes', 'bytesIn', 'bytesOut', 'rate', 'packets'].includes(col)
						? 'desc'
						: 'asc',
		});
	}
	function toggleRail() {
		if (mobile) {
			sheet = !sheet;
			if (sheet) schedule();
		} else changeView({ rail: !view.rail });
	}
	function chooseClient(key: string) {
		sheet = false;
		filter({ clientKey: filters.clientKey === key ? '' : key });
	}
	function bucket(kind: 'route' | 'client' | 'host' | 'engine' | 'groupId', key: string) {
		if (key === '@other') return;
		if (kind === 'engine' || kind === 'groupId') {
			filter({ [kind]: filters[kind] === key ? '' : key });
			return;
		}
		if (kind === 'route') {
			const tunnel = filterRoute(key);
			filter({ tunnel: filters.tunnel === tunnel ? 'all' : tunnel });
		} else if (kind === 'client') {
			if (legacy) filter({ search: key });
			else chooseClient(key);
		} else if (legacy) filter({ search: key });
		else filter({ dstIP: filters.dstIP === key ? '' : key });
	}
	function start() {
		stop?.();
		stop = startVisiblePoll(() => {
			if (!busy && !pending && !timer && !loading) return load();
		}, 30000);
	}
	function togglePause() {
		paused = !paused;
		if (paused) {
			stop?.();
			if (!dirty && !busy) cancel();
		} else start();
	}
	function ask(c: ConntrackConnection) {
		if (current && canReset(c)) {
			pending = c;
			pendingAt = Date.now();
		}
	}
	async function kill() {
		if (!pending || busy || !current) return;
		const target = pending;
		if (!canReset(target)) {
			pending = null;
			return;
		}
		if (Date.now() - pendingAt > 30000 || !data?.connections.includes(target)) {
			pending = null;
			notifications.error(m.cx_retry());
			await load();
			return;
		}
		busy = true;
		cancel();
		try {
			const ok = await api.killConnection({
				flowId: target.flowId,
				src: target.src,
				dst: target.dst,
				srcPort: target.srcPort,
				dstPort: target.dstPort,
				protocol: target.protocol,
			});
			if (!alive) return;
			if (ok) {
				notifications.success(m.diag_conn_killed());
				selection = null;
			} else notifications.error(m.diag_conn_kill_failed());
		} catch {
			if (alive) notifications.error(m.diag_conn_kill_failed());
		} finally {
			busy = false;
			pending = null;
			if (alive) await load();
		}
	}
	onMount(() => {
		alive = true;
		try {
			view = normalizeView(JSON.parse(localStorage.getItem(storageKey) ?? 'null'));
		} catch {
			view = defaults();
		}
		const mq = window.matchMedia('(max-width: 900px)');
		const resize = () => {
			mobile = mq.matches;
			sheet = false;
			if (ready && showClients) schedule();
		};
		resize();
		mq.addEventListener('change', resize);
		ready = true;
		loading = false;
		untrack(start);
		return () => {
			alive = false;
			stop?.();
			cancel();
			mq.removeEventListener('change', resize);
		};
	});
</script>

{#snippet toolbar()}
	<div class="cm cm-line">
		{#if monitor?.routing?.active}<small title={m.ce_mode()}
				>{monitor.routing.active === 'firc' ? 'AWGM Route' : 'Sing-box · ' + modeName(monitor.routing.mode)}</small
			>{/if}
		<div class="cm-line ca-switch">
			<button disabled={busy || !!pending} aria-pressed={!analytics} onclick={() => switchMode(false)}
				>{m.ca_monitor()}</button
			>
			<button
				disabled={busy || !!pending || (!analytics && !monitor?.scope)}
				aria-pressed={analytics}
				onclick={() => switchMode(true)}><ChartNoAxesColumn size={16} />{m.ca_analysis()}</button
			>
		</div>
		<span class="cm-status" class:offline={failed || paused} role="status"
			>{failed ? m.cm_stale() : paused ? m.cm_paused() : loading ? m.cm_loading() : m.cm_live()}</span
		>
		{#if data}<time datetime={data.fetchedAt}>{new Date(data.fetchedAt).toLocaleTimeString()}</time>{/if}
		<button
			onclick={togglePause}
			aria-label={paused ? m.cm_resume() : m.cm_pause()}
			title={paused ? m.cm_resume() : m.cm_pause()}
			>{#if paused}<Play size={15} />{:else}<Pause size={15} />{/if}<span class="cm-wide"
				>{paused ? m.cm_resume() : m.cm_pause()}</span
			></button
		>
		<button
			disabled={loading || busy}
			onclick={() => load()}
			aria-label={m.connections_refresh_aria()}
			title={m.common_refresh()}><RefreshCw size={15} /></button
		>
	</div>
{/snippet}

{#if hasPageHeader}
	<div class="cm-toolbar-row">{@render toolbar()}</div>
{:else}
	<PageHeader {title}>
		{#snippet actions()}{@render toolbar()}{/snippet}
	</PageHeader>
{/if}
{#if changed}<button class="cm" onclick={() => (changed = false)}>{m.ce_changed()} ×</button>{/if}
{#if monitor?.routing}
	{@const r = monitor.routing}
	{#if r.dnsReason}<small>{r.dnsReason === 'read' ? m.cx_dns_read() : m.cx_gap()}</small>{/if}
	{#if r.clashReason}<small>{r.clashReason === 'read' ? m.ce_partial() : m.cx_clash()}</small>{/if}
	{#if !r.active}<small>{m.ce_inactive()}</small>{:else if r.active === 'singbox' && r.clash === 'unavailable'}<small
			>Sing-box · {r.mode} · {m.ce_partial()}</small
		>{/if}
{/if}
{#snippet devices()}
	<Devices
		{data}
		value={filters.clientKey}
		query={clientSearch}
		offset={clientOffset}
		onchoose={(k) => (legacy ? bucket('client', k) : chooseClient(k))}
		onquery={(q) => {
			clientSearch = q;
			clientOffset = 0;
			schedule(true);
		}}
		onpage={(n) => {
			clientOffset = n;
			schedule();
		}}
		onclose={toggleRail}
	/>
{/snippet}
<div class="cm cm-monitor">
	{#if failed}<div class="cm-line cm-card" role="alert">
			{m.diag_conn_load_failed()}
			{data ? m.cm_stale() : ''}<button onclick={() => load()}>{m.cm_retry()}</button>
		</div>{/if}
	{#if analytics}
		<ConnectionsFilterPanel
			{analytics}
			{filters}
			{view}
			{data}
			{showClients}
			bind:panel
			{toggleRail}
			{filter}
			{changeView}
		/>
		{#if !dirty}<ConnectionsAnalytics
				{data}
				dimension={view.dimension}
				metric={view.metric}
				disabled={!current}
				onchoose={choose}
				onpick={pickRank}
				onpage={(n) => {
					rankOffset = n;
					schedule();
				}}
			/>
		{:else if !failed}<div role="status">{m.cm_loading()}</div>{/if}
	{:else}
		{#if data && !dirty}<ConnectionsTotalsBar
				{data}
				disabled={!current}
				active={monitor?.scope ? filters.routeKey : filters.tunnel}
				onpick={pickRoute}
			/>{/if}
		<div class="cm-layout" class:rail={view.rail && !mobile}>
			{#if !mobile && view.rail}<aside class="cm-card">{@render devices()}</aside>{/if}
			<div class="cm-results">
				<ConnectionsFilterPanel {filters} {view} {data} {showClients} bind:panel {toggleRail} {filter} {changeView} />
				<ConnectionsGroupBar {filters} {view} {data} {filter} {changeView} {sortBy} />
				<div aria-busy={loading}>
					{#if dirty && loading}<div role="status">{m.cm_loading()}</div>{/if}
					{#if data || !dirty}
						<ConnectionsTable
							connections={data?.connections ?? []}
							group={view.group}
							pagination={data?.pagination ?? { total: 0, offset: 0, limit, returned: 0 }}
							selectedKey={selected ? selected.flowId || connKey(selected) : null}
							sortBy={view.sort}
							sortDir={view.dir}
							interval={monitor?.interval}
							cols={view.cols.filter((k) => hasDimension(monitor?.routing, k))}
							onSortChange={sortBy}
							onPageChange={(n) => {
								offset = n;
								schedule();
							}}
							onSelect={(key) => (selection = data?.connections.find((c) => (c.flowId || connKey(c)) === key) ?? null)}
							onKill={ask}
							disabled={!current}
							showSkeleton={loading && !data}
							empty={data?.stats.total === 0
								? m.cm_no_data()
								: filters.active && !monitor?.interval
									? sampleStatus(monitor?.rateReason)
									: m.connections_empty()}
						/>
					{/if}
				</div>
			</div>
		</div>
		{#if mobile && sheet}<Drawer title={m.cm_devices()} onclose={() => (sheet = false)}>{@render devices()}</Drawer
			>{/if}
		{#if selection}
			{@const c = selected ?? selection}
			<ConnectionDetailsPanel
				conn={c}
				routing={monitor?.routing}
				{paused}
				onNeedRefresh={() => {
					if (!paused && !busy && !pending && !savingRule && !loading && !analytics) void load();
				}}
				onExact={filter}
				onSaving={(v, refresh) => {
					savingRule = v;
					if (!v && alive && (refresh || dirty)) void load();
				}}
				missing={!selected}
				disabled={!current || !selected}
				confirming={!!pending}
				onClose={() => (selection = null)}
				onKill={() => ask(c)}
				onEngine={c.engine ? () => filter({ engine: c.engine }) : undefined}
				onGroup={c.groupId ? () => filter({ groupId: c.groupId }) : undefined}
				stamp={data?.fetchedAt}
				onFilterClient={() => filter(legacy ? { search: c.clientName || c.src } : { clientKey: c.clientKey || c.src })}
				onDst={monitor?.routing && !hostKey(c)
					? undefined
					: () =>
							filter(legacy ? { search: c.dst } : monitor?.routing ? { destinationKey: hostKey(c) } : { dstIP: c.dst })}
				onRoute={() => filter(c.exitKey ? { routeKey: c.exitKey } : { tunnel: filterRoute(routeKey(c)) })}
			/>
		{/if}{/if}
</div>
{#if pending}
	<ConfirmModal
		open
		title={m.cm_confirm()}
		message={pending.protocol.toUpperCase() +
			' ' +
			endpoint(pending.src, pending.srcPort) +
			' → ' +
			endpoint(pending.dst, pending.dstPort)}
		secondary={pending.panel ? m.cm_self() : m.cm_warn()}
		confirmLabel={m.connections_kill()}
		{busy}
		onConfirm={kill}
		onClose={() => {
			if (!busy) pending = null;
		}}
	/>
{/if}

<style>
	.cm-toolbar-row {
		display: flex;
		justify-content: flex-end;
		margin-top: -0.75rem;
		margin-bottom: 0.75rem;
	}
	@media (max-width: 768px) {
		.cm-toolbar-row {
			justify-content: flex-start;
		}
	}
</style>
