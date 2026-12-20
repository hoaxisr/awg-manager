<script lang="ts">
	import { untrack } from 'svelte';
	import {
		modeName,
		conditionName,
		evidenceSignature,
		routingEvidenceSignature,
		needsLateDnsRefresh,
		normProto,
	} from '$lib/utils/connectionsView';
	import { m } from '$lib/i18n';
	import { api } from '$lib/api/client';
	import type { ConntrackConnection, RouteExplanation, RouteStep } from '$lib/types';
	import { formatBytes, formatDuration } from '$lib/utils/format';
	import { Button } from '$lib/components/ui';
	import { IpInspectSection } from '$lib/components/diagnostics';
	import Drawer from './MonitorDrawer.svelte';
	import { copyToClipboard } from '$lib/utils/clipboard';
	import { notifications } from '$lib/stores/notifications';
	import {
		routeKey,
		originLabel,
		isRouter,
		routeColor,
		endpoint,
		canReset,
		connKey,
		engineName,
		sourceLabel,
	} from '$lib/utils/connectionsView';
	import FlowRuleModal from './FlowRuleModal.svelte';
	import type { FlowRouting } from '$lib/types';
	import type { Filters } from '$lib/utils/connectionsView';
	interface Props {
		routing?: FlowRouting;
		onExact?: (p: Partial<Filters>) => void;
		conn: ConntrackConnection;
		onClose: () => void;
		onKill: () => void;
		onFilterClient: () => void;
		missing?: boolean;
		disabled?: boolean;
		confirming?: boolean;
		paused?: boolean;
		onNeedRefresh?: () => void;
		onSaving?: (v: boolean,refresh:boolean) => void;
		onDst?: () => void;
		onRoute?: () => void;
		onEngine?: () => void;
		onGroup?: () => void;
		stamp?: string;
	}
	let {
		routing,
		onExact,
		conn,
		onClose,
		onKill,
		onFilterClient,
		missing,
		disabled,
		confirming,
		paused,
		onNeedRefresh,
		onSaving,
		onDst,
		onRoute,
		onEngine,
		onGroup,
		stamp,
	}: Props = $props();
	let detail = $state<RouteExplanation | null>(null),
		detailKey = $state(''),
		detailEvidence = $state(''),
		detailRouting = $state(''),
		loading = $state(false),
		failed = $state(false),
		retry = $state(0),
		inspect = $state(true);
	let submitting = $state(false);
	let quickAddOpen = $state(false),
		target = $state<{ ip?: string; domain?: string; prefix?: string }>({});
	let lastKey = '',
		lastRetry = 0,
		lastLateProbe = 0,
		explainSeq = 0;
	let lateProbe = $state(0);
	let lateDnsKey = '',
		lateDnsAttempts = $state(0);
	let inFlightLateAbort: AbortController | null = null;
	$effect(() => {
		const id = conn.flowId,
			key = connKey(conn),
			evSig = evidenceSignature(conn),
			rtSig = routingEvidenceSignature(routing),
			curRetry = retry,
			curLateProbe = lateProbe;
		if (key !== lastKey) {
			detail = null;
			detailKey = '';
			detailEvidence = '';
			detailRouting = '';
			lastKey = key;
			lastRetry = curRetry;
			lastLateProbe = curLateProbe;
			inspect = true;
			failed = false;
		}
		if (missing && !submitting) quickAddOpen = false;
		if (missing || !id) {
			loading = false;
			return;
		}
		const cur = untrack(() => ({
			detail,
			detailKey,
			detailEvidence,
			detailRouting,
		}));
		const matchesCached =
			cur.detail !== null &&
			cur.detailKey === key &&
			cur.detailEvidence === evSig &&
			cur.detailRouting === rtSig &&
			cur.detail.status !== 'expired';
		if (matchesCached && curRetry === lastRetry && curLateProbe === lastLateProbe) {
			loading = false;
			return;
		}
		const isLateProbe = matchesCached && curRetry === lastRetry && curLateProbe !== lastLateProbe;
		if (
			!isLateProbe &&
			cur.detail !== null &&
			(cur.detailKey !== key ||
				cur.detailEvidence !== evSig ||
				cur.detailRouting !== rtSig ||
				cur.detail.status === 'expired')
		) {
			detail = null;
			detailKey = '';
			detailEvidence = '';
			detailRouting = '';
		}
		const abort = new AbortController();
		const reqSeq = ++explainSeq;
		lastRetry = curRetry;
		lastLateProbe = curLateProbe;
		if (isLateProbe) inFlightLateAbort = abort;
		loading = true;
		failed = false;
		api
			.explainConnection(id, abort.signal)
			.then((result) => {
				if (!abort.signal.aborted && reqSeq === explainSeq && result.flowId === id && connKey(conn) === key) {
					detail = result;
					detailKey = key;
					detailEvidence = evSig;
					detailRouting = rtSig;
				}
			})
			.catch(() => {
				if (!abort.signal.aborted && reqSeq === explainSeq) failed = true;
			})
			.finally(() => {
				if (inFlightLateAbort === abort) inFlightLateAbort = null;
				if (!abort.signal.aborted && reqSeq === explainSeq) loading = false;
			});
		return () => {
			if (inFlightLateAbort === abort) inFlightLateAbort = null;
			abort.abort();
		};
	});
	$effect(() => {
		if (paused || missing || disabled) {
			if (inFlightLateAbort) {
				const ab = inFlightLateAbort;
				inFlightLateAbort = null;
				ab.abort();
				loading = false;
			}
		}
	});
	$effect(() => {
		const key = connKey(conn);
		if (key !== lateDnsKey) {
			lateDnsKey = key;
			untrack(() => {
				lateDnsAttempts = 0;
			});
		}
		const waiting =
			!missing &&
			!paused &&
			!disabled &&
			!loading &&
			!failed &&
			active?.status === 'snapshot' &&
			!hasLateDns &&
			needsLateDnsRefresh(
				conn,
				routing,
				active.steps.some((s) => s.kind === 'pool'),
			);
		const useReadOnlyProbe = !conn.generation && !!conn.flowId;
		if (!waiting || (!useReadOnlyProbe && (!conn.generation || !onNeedRefresh)) || lateDnsAttempts >= 2) return;
		const t = setTimeout(() => {
			lateDnsAttempts++;
			if (useReadOnlyProbe) lateProbe++;
			else onNeedRefresh?.();
		}, 3500);
		return () => clearTimeout(t);
	});
	let proxy = $derived(['http', 'mixed', 'socks'].includes(conn.mode ?? ''));
	const fallback = $derived<RouteStep[]>([
		{
			kind: 'client',
			value: conn.clientName,
			detail: endpoint(conn.src, conn.srcPort),
			confidence: 'confirmed',
			source: 'conntrack',
		},
		{ kind: conn.engine || 'unknown', value: conn.fircGroup, source: 'conntrack', confidence: 'inferred' },
		...(conn.interface
			? [
					{
						kind: 'interface',
						value: conn.tunnelName,
						detail: conn.interface,
						source: 'conntrack',
						confidence: 'correlated',
					},
				]
			: []),
		{
			kind: 'destination',
			detail: proxy ? conn.domain || conn.targetIP || m.ce_un() : endpoint(conn.dst, conn.dstPort),
			source: proxy ? 'singbox_clash' : 'conntrack',
			confidence: proxy ? (conn.domain || conn.targetIP ? 'correlated' : 'unknown') : 'confirmed',
		},
	]);
	let active = $derived(
		detail && detailKey === connKey(conn)
			? missing || (detailEvidence === evidenceSignature(conn) && detailRouting === routingEvidenceSignature(routing))
				? detail
				: null
			: null,
	);
	let hasLateDns = $derived(!!active?.steps.some((s) => s.kind === 'dns' || s.kind === 'fake'));
	let writable = $derived(
		!!routing?.active &&
			routing.state === 'active' &&
			!missing &&
			!disabled &&
			!conn.ambiguous &&
			!!conn.flowId &&
			active?.status === 'snapshot',
	);
	let steps = $derived(active?.steps.length ? active.steps : fallback);
	let tech = $derived(active?.technical);
	let seconds = $derived(
		stamp && active?.start ? Math.floor((Date.parse(stamp) - Date.parse(active.start)) / 1000) : -1,
	);
	let inspectIP = $derived(
		conn.ambiguous || conn.poolRisk || conn.engine === 'local' || (conn.fakeIp && !conn.realIp && !conn.targetIP)
			? ''
			: conn.engine === 'singbox' && conn.targetIP
				? conn.targetIP
				: conn.engine === 'singbox' && ['http', 'mixed', 'socks', 'fakeip'].includes(conn.mode ?? '')
					? ''
					: conn.mode === 'redirect' && !conn.fakeIp && !steps.some((s) => s.kind === 'pool')
						? conn.dst
						: conn.realIp ||
							(!conn.fakeIp &&
							!steps.some((s) => s.kind === 'pool') &&
							(!conn.flowId || active?.status === 'snapshot')
								? conn.dst
								: ''),
	);
	function title(s: RouteStep) {
		switch (s.kind) {
			case 'tun':
				return m.rx_tun();
			case 'policy':
				return m.rx_policy();
			case 'client':
				return originLabel(conn) || s.value || m.rx_client();
			case 'dns':
				return m.rx_dns();
			case 'firc':
				return ['AWGM Route', s.value].filter(Boolean).join(' · ');
			case 'singbox':
				return ['Sing-box', modeName(s.value)].filter(Boolean).join(' · ');
			case 'system':
			case 'local':
			case 'unknown':
				return engineName(s.kind);
			case 'fake':
				return m.rx_fake();
			case 'pool':
				return m.rx_pool();
			case 'dnat':
				return conn.mode === 'redirect' ? m.rx_redirect() : m.rx_nat();
			case 'rule':
				return m.rx_rule();
			case 'candidate':
				return m.rx_candidate();
			case 'active':
				return m.rx_active();
			case 'hop':
				return m.ce_chain();
			case 'urltest':
				return 'URLTest';
			case 'selector':
				return m.rx_selector();
			case 'fallback':
				return 'Fallback';
			case 'outbound':
				return m.rx_outbound();
			case 'interface':
				return conn.routeClass === 'direct' ? m.diag_conn_filter_direct() : s.value || s.detail || m.cm_iface();
			case 'unknownExit':
				return m.rx_unknownexit();
			default:
				return s.value || m.rx_destination();
		}
	}
	function note(s: RouteStep) {
		switch (s.kind) {
			case 'rule':
				return [conditionName(s.value), s.detail].filter(Boolean).join(' · ');
			case 'firc':
				return s.value ? m.rx_groupmark() : m.rx_marked();
			case 'system':
				return sourceLabel(conn);
			case 'pool':
				return s.value + ' · ' + m.rx_poolnote();
			case 'dnat':
				return s.value + ' → ' + s.detail;
			case 'unknownExit':
				if (s.detail === 'udp_unmatched') return m.cx_udp_unmatched();
				if (s.detail === 'clash_ambiguous') return m.ce_amb();
				if (s.detail === 'clash_unavailable') return m.ce_partial();
				if (s.detail === 'clash_missing') return m.ce_miss();
				return m.co_why();
			case 'interface':
				return s.detail ? m.cm_iface() + ' ' + s.detail : '';
			case 'client':
				return isRouter(conn)
					? s.detail + ' · ' + (conn.origin === 'transport' ? m.co_outer() : m.co_service())
					: s.detail;
			case 'singbox':
				return s.detail;
			case 'destination':
				return s.detail + (conn.fakeIp && !conn.realIp && !conn.targetIP ? ' · ' + m.rx_destunknown() : '');
			default:
				return [s.value, s.detail].filter(Boolean).join(' · ');
		}
	}
	function color(k: string) {
		if (k === 'interface' || k === 'outbound') return routeColor(routeKey(conn));
		if (['fake', 'dnat', 'dns'].includes(k)) return '#11a38b';
		if (['singbox', 'selector', 'rule'].includes(k)) return '#dc8a32';
		if (k.startsWith('unknown')) return 'var(--color-text-muted)';
		return 'var(--color-accent)';
	}
	function proof(s: RouteStep) {
		return (
			(s.confidence === 'confirmed'
				? m.rx_confirmed()
				: s.confidence === 'correlated'
					? m.rx_correlated()
					: s.confidence === 'inferred'
						? m.rx_inferred()
						: m.rx_missing()) +
			' · ' +
			s.source
		);
	}
	async function copy(v: string) {
		if (await copyToClipboard(v)) notifications.success(m.cm_copied());
		else notifications.error(m.cm_failed());
	}
	function rate(v?: number) {
		return v == null ? '—' : formatBytes(v) + m.cm_sec();
	}
</script>

<Drawer title={m.connections_details_title()} onclose={onClose} locked={quickAddOpen || confirming}>
	<div class="explanation">
		{#if missing}<strong role="status">{m.cm_missing()}</strong>{/if}
		<h2>{proxy ? conn.domain || conn.targetIP || m.ce_un() : conn.domain || conn.dst}</h2>
		<div class="sub">{[conn.protocol.toUpperCase(), conn.state].filter(Boolean).join(' · ')}</div>
		<div class="traffic">
			{#if conn.counted === false}{m.cm_unavailable()}{:else}<span>↓ {formatBytes(conn.bytesIn)}</span><span
					>↑ {formatBytes(conn.bytesOut)}</span
				>{/if}
		</div>
		<h3>{m.rx_why()}</h3>
		{#if loading && !active}<small role="status">{m.rx_loading()}</small>{/if}
		{#if failed}<div role="alert">
				{m.rx_partial()} <button onclick={() => retry++}>{m.cm_retry()}</button>
			</div>{/if}
		{#if active?.status === 'expired'}<small>{m.rx_expired()}</small>{:else if active?.incomplete}<small
				>{m.rx_partial()}</small
			>{/if}
		<ol>
			{#each steps as s, i (i)}
				<li
					class:soft={s.confidence === 'inferred' || s.confidence === 'unknown'}
					style:--tone={color(s.kind)}
					title={proof(s)}
				>
					<span class="node"></span>
					<div class="line">
						{#if s.kind === 'interface' || s.kind === 'outbound'}<span class="dot"></span>{/if}{title(s)}
					</div>
					{#if note(s)}<small>{note(s)}</small>{/if}
					{#if s.kind === 'dns' && active?.addresses?.length}
						<details>
							<summary>{m.rx_other()} ({active.addresses.length})</summary>
							{#each active.addresses as ip}<div class:used={ip === conn.realIp}>
									{ip}{ip === conn.realIp ? ' ✓' : ''}
								</div>{/each}
						</details>
					{/if}
				</li>
			{/each}
		</ol>
		{#if inspectIP}
			<details bind:open={inspect}>
				<summary>{m.co_ip()} · {inspectIP}</summary>
				{#if inspect}{#key inspectIP}<IpInspectSection
							ip={inspectIP}
							universal
							domain={conn.domain}
							routeCard={true}
							onOpenQuickAdd={writable
								? (v) => {
										target = v;
										quickAddOpen = true;
									}
								: undefined}
						/>{/key}{/if}
			</details>
		{/if}

		<dl>
			{#if seconds >= 0}<dt>{m.rx_duration()}</dt>
				<dd>{formatDuration(seconds)}</dd>
			{:else if conn.observed}<dt>{m.rx_observed()}</dt>
				<dd>{formatDuration(conn.observed)}</dd>{/if}
			<dt>{m.rx_rx()}</dt>
			<dd>{rate(conn.inRate)}</dd>
			<dt>{m.rx_tx()}</dt>
			<dd>{rate(conn.outRate)}</dd>
		</dl>
		<div class="actions">
			<Button size="sm" variant="ghost" onclick={onFilterClient}>{m.rx_onlyclient()}</Button>
			{#if onDst}<Button size="sm" variant="ghost" onclick={onDst}>{m.rx_onlyhost()}</Button>{/if}
			{#if onRoute}<Button size="sm" variant="ghost" onclick={onRoute}>{m.cm_only_route()}</Button>{/if}
			{#if conn.ruleKey}<Button size="sm" variant="ghost" onclick={() => onExact?.({ ruleKey: conn.ruleKey })}
					>{m.ce_rule()}</Button
				>{/if}
			{#if conn.outboundKey}<Button
					size="sm"
					variant="ghost"
					onclick={() => onExact?.({ outboundKey: conn.outboundKey })}>{m.ce_out()}</Button
				>{/if}
			{#if conn.selectionKey}<Button
					size="sm"
					variant="ghost"
					onclick={() => onExact?.({ selectionKey: conn.selectionKey })}>{m.ce_sel()}</Button
				>{/if}
			{#if onGroup}<Button size="sm" variant="ghost" onclick={onGroup}>{m.rx_onlygroup()}</Button>{/if}
			{#if onEngine}<Button size="sm" variant="ghost" onclick={onEngine}>{m.rx_onlyengine()}</Button>{/if}
		</div>
		{#if !hasLateDns}
			{#if conn.poolRisk}<small>{m.cx_pool()}</small>{:else if !conn.fakeIp && !conn.domain && steps.some((s) => s.kind === 'pool') && (conn.realIp || conn.targetIP)}<small>{m.cx_pool_dns()}</small>{/if}
		{/if}
		{#if conn.flowId && !conn.generation && ['tcp', 'udp'].includes(normProto(conn.protocol))}<small>{m.cx_identity()}</small>{/if}
		{#if !active?.steps.some((s) => s.kind === 'unknownExit' && s.detail)}
			{#if conn.ambiguous}<small>{m.ce_amb()}</small>{:else if conn.engine === 'singbox' && !conn.outbound}<small
					>{routing?.clash && routing.clash !== 'available' ? m.ce_partial() : m.ce_miss()}</small
				>{/if}
		{/if}
		{#if missing}<small>{m.ce_stale()}</small>{:else if !writable}<small
				>{routing?.active ? m.cx_readonly() : m.ce_inactive()}</small
			>
		{:else if conn.domain && !inspectIP}<Button
				size="sm"
				onclick={() => {
					target = { domain: conn.domain, ip: inspectIP };
					quickAddOpen = true;
				}}>{m.ce_add()} · {routing?.active === 'firc' ? 'AWGM Route' : 'Sing-box'}</Button
			>{/if}
		{#if routing?.active === 'singbox'}<a
				href={routing.mode === 'fakeip-tun' ? '/routing?tab=fakeip' : '/routing?tab=singbox'}
				>{m.ce_edit()} · {modeName(routing.mode)} ↗</a
			>{/if}
		{#if routing?.active === 'firc'}<a href="/routing?tab=firc&firc=groups">{m.rx_groups()} ↗</a>{/if}
		<details>
			<summary>{m.rx_technical()}</summary>
			<dl>
				{#each [[m.connections_col_source(), endpoint(conn.src, conn.srcPort)], ['MAC', conn.clientMac], [proxy ? m.cx_listener() : m.rx_destination(), endpoint(conn.dst, conn.dstPort)], [m.rx_engine(), engineName(conn.engine || 'unknown')], [m.rx_group(), conn.groupId], [m.cm_iface(), conn.interface], ['mark', tech ? '0x' + tech.mark
									.toString(16)
									.padStart(8, '0') : ''], ['nmark', tech ? '0x' + tech.nmark
									.toString(16)
									.padStart(8, '0') : ''], ['ifw', tech?.ifw], ['ifl', tech?.ifl], ['zone', tech?.zone], ['id', tech?.id], ['REPLY src', tech?.replySrc ? endpoint(tech.replySrc, tech.replySrcPort || 0) : ''], ['REPLY dst', tech?.replyDst ? endpoint(tech.replyDst, tech.replyDstPort || 0) : ''], [m.cm_timeout(), conn.ttl ? m.connections_ttl_seconds( { ttl: conn.ttl } ) : ''], [m.cm_packets(), conn.counted === false ? '—' : String(conn.packets)], [m.rx_dnsstamp(), active?.dnsAt ? new Date(active.dnsAt * 1000).toLocaleString() : '']] as pair}
					{#if pair[1]}<dt>{pair[0]}</dt>
						<dd><button onclick={() => copy(String(pair[1]))}>{pair[1]} ⧉</button></dd>{/if}
				{/each}
			</dl>
			{#each steps as s}<small>{title(s)} · {proof(s)}</small>{/each}
		</details>
		{#if canReset(conn)}<div>
				<Button size="sm" variant="outline-danger" disabled={!!disabled} onclick={onKill}>{m.rx_reset()}</Button>
			</div>{/if}
	</div>
</Drawer>
{#if quickAddOpen && routing?.active}
	{#key routing.active + routing.mode}
		<FlowRuleModal
			flowId={conn.flowId || ''}
			disabled={!writable}
			onSaving={(v) => {
				submitting = v;
				onSaving?.(v, !quickAddOpen);
			}}
			engine={routing.active}
			mode={routing.mode}
			transport={conn.origin === 'transport'}
			{...target}
			onclose={() => (quickAddOpen = false)}
		/>
	{/key}
{/if}

<style>
	:global(.drawer:has(.explanation)) {
		border-top: 4px solid var(--color-accent);
	}
	:global(.drawer:has(.explanation) .drawer-header h3) {
		font-size: 12px;
		font-weight: 500;
		letter-spacing: 0.025em;
		text-transform: uppercase;
		color: var(--color-text-secondary);
	}
	:global(.drawer:has(.explanation) .drawer-header) {
		padding-bottom: 10px;
	}
	.explanation .actions :global(button) {
		border: 1px solid var(--color-border);
		border-radius: 5px;
	}

	.explanation {
		display: grid;
		grid-template-columns: minmax(0, 1fr);
		gap: 13px;
		font-size: 13px;
		overflow-wrap: anywhere;
		padding: 0 4px 20px;
	}
	h2,
	h3,
	ol,
	dl,
	dd {
		margin: 0;
	}
	h2 {
		font-size: 21px;
		font-weight: 600;
		line-height: 1.2;
	}
	h3 {
		margin-top: 10px;
		font-weight: 650;
		font-size: 15px;
	}
	.sub,
	small,
	dt,
	summary {
		color: var(--color-text-secondary);
		font-size: 12px;
	}
	.traffic {
		display: flex;
		gap: 12%;
		border-radius: 7px;
		background: var(--color-bg-tertiary);
		padding: 12px 14px;
		border: 1px solid var(--color-border);
		font-weight: 550;
	}
	ol {
		padding: 5px 0 0 8px;
		list-style: none;
	}
	li {
		position: relative;
		padding-left: 22px;
		border-left: 2px solid color-mix(in srgb, var(--tone) 35%, transparent);
		padding-bottom: 21px;
	}
	li:last-child {
		padding-bottom: 0;
		border-left-color: transparent;
	}
	.soft {
		border-left-style: dashed;
	}
	.node {
		position: absolute;
		left: -7px;
		top: 3px;
		width: 12px;
		height: 12px;
		border: 2px solid var(--tone);
		background: var(--color-bg-secondary);
		border-radius: 50%;
	}
	.dot {
		display: inline-block;
		width: 9px;
		height: 9px;
		border-radius: 3px;
		margin-right: 5px;
		background: var(--tone);
	}
	.line {
		font-weight: 500;
		line-height: 18px;
	}
	.used,
	a,
	button {
		color: var(--color-accent);
	}
	small {
		display: block;
		margin-top: 3px;
		line-height: 1.5;
	}
	li details {
		margin-top: 4px;
		font-size: 12px;
	}
	dl {
		display: grid;
		grid-template-columns: auto minmax(0, 1fr);
		gap: 7px 12px;
		font-variant-numeric: tabular-nums;
		margin: 7px 0;
	}
	dd {
		text-align: right;
	}
	summary,
	button {
		cursor: pointer;
	}
	dd button {
		text-align: right;
		overflow-wrap: anywhere;
	}
	.actions {
		display: flex;
		flex-wrap: wrap;
		gap: 6px;
	}
</style>
