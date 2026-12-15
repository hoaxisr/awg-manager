<script lang="ts">
	import { untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import { Eye, EyeOff } from 'lucide-svelte';
	import type { MasqueDashboardTunnel } from '$lib/types';
	import { Toggle, TrafficSparkline, TrafficChart, Badge, TunnelListActions } from '$lib/components/ui';
	import type { StatusDotVariant } from '$lib/components/ui/StatusDot.svelte';
	import TunnelTitleRow from './TunnelTitleRow.svelte';
	import TunnelPingButton from './TunnelPingButton.svelte';
	import DefaultRouteBadge from './DefaultRouteBadge.svelte';
	import WarpAutopilotBadge from './WarpAutopilotBadge.svelte';
	import TunnelDiagnosticsModal from '$lib/components/testing/TunnelDiagnosticsModal.svelte';
	import { formatDuration, secondsSince, formatBitRate } from '$lib/utils/format';
	import { getTrafficRates, subscribeTraffic, loadHistory } from '$lib/stores/traffic';
	import { tunnels, formatMasqueProbeTitle } from '$lib/stores/tunnels';

	interface Props {
		tunnel: MasqueDashboardTunnel;
		view?: 'cards' | 'compact' | 'list';
		toggleLoading?: boolean;
		deleteLoading?: boolean;
		autoConnectivityNonce?: number;
		autoConnectivityDelayMs?: number;
		onToggleOnOff?: () => void;
		ondelete?: () => void;
		ondetail?: (id: string) => void;
	}

	let {
		tunnel,
		view = 'cards',
		toggleLoading = false,
		deleteLoading = false,
		autoConnectivityNonce = 0,
		autoConnectivityDelayMs = 0,
		onToggleOnOff,
		ondelete,
		ondetail,
	}: Props = $props();

	let isUnreadable = $derived(Boolean(tunnel.unreadable));
	let isOn = $derived(!isUnreadable && (tunnel.enabled || tunnel.running));
	let hasDefaultRoute = $derived(tunnel.defaultRoute !== false);
	let effectiveError = $derived(isUnreadable ? m.warpscout_masque_unreadable_hint() : (tunnel.lastError ?? ''));

	const masqueProbeMap = tunnels.masqueProbeMap;
	let probe = $derived($masqueProbeMap.get(tunnel.id));
	let probeConnectivity = $derived<'idle' | 'connected' | 'disconnected' | 'checking'>(
		!tunnel.running ? 'idle' : (probe?.state ?? 'idle'),
	);
	let probeChecking = $derived(tunnel.running && probe?.state === 'checking');
	let probeLatencyMs = $derived(tunnel.running ? (probe?.latencyMs ?? null) : null);
	let probeTitle = $derived(tunnel.running ? formatMasqueProbeTitle(probe) : undefined);
	let probeDown = $derived(tunnel.running && probe?.state === 'disconnected');

	let statusDot = $derived.by((): { variant: StatusDotVariant; pulse: boolean; label: string } => {
		if (isUnreadable) {
			return { variant: 'warning', pulse: false, label: m.warpscout_masque_unreadable_badge() };
		}
		if (tunnel.running) {
			if (probeDown) {
				return { variant: 'error', pulse: false, label: m.tunnels_card_status_no_link() };
			}
			return { variant: 'success', pulse: false, label: m.tunnels_status_active() };
		}
		if (tunnel.enabled) {
			return { variant: 'warning', pulse: true, label: m.tunnels_masque_connecting() };
		}
		return { variant: 'muted', pulse: false, label: m.tunnels_status_off() };
	});

	let borderState = $derived.by<'running' | 'recovering' | 'transitional' | 'disabled'>(() => {
		if (isUnreadable) return 'recovering';
		if (tunnel.running) return probeDown ? 'recovering' : 'running';
		if (tunnel.enabled && tunnel.lastError) return 'recovering';
		if (tunnel.enabled) return 'transitional';
		return 'disabled';
	});

	let autoNonce = $derived(autoConnectivityNonce);
	let lastAutoConnectivityNonce = 0;
	$effect(() => {
		const nonce = autoNonce;
		if (nonce <= 0 || nonce === lastAutoConnectivityNonce) return;
		lastAutoConnectivityNonce = nonce;
		if (!untrack(() => tunnel.running)) return;
		const delay = untrack(() => autoConnectivityDelayMs);
		const id = untrack(() => tunnel.id);
		const timer = setTimeout(() => {
			untrack(() => void tunnels.probeMasque(id));
		}, delay);
		return () => clearTimeout(timer);
	});

	let transportLabel = $derived(tunnel.masque?.transport === 'http2' ? 'HTTP/2' : 'HTTP/3');

	let showEndpoint = $state(false);
	let diagnosticsOpen = $state(false);

	let serverHost = $derived.by(() => {
		const ep = tunnel.endpoint ?? '';
		const match = ep.match(/^(?:\[([^\]]+)\]|([^:]+)):(\d+)$/);
		if (match) return match[1] || match[2] || ep;
		return ep;
	});

	let serverPort = $derived.by(() => {
		const ep = tunnel.endpoint ?? '';
		const match = ep.match(/:(\d+)$/);
		return match ? match[1] : '';
	});

	let rxRates = $state<number[]>([]);
	let txRates = $state<number[]>([]);

	let tunnelId = $derived(tunnel.id);
	let chartHeight = $derived(view === 'compact' ? 76 : 100);
	let inlineRxRate = $derived(rxRates.length > 0 ? rxRates[rxRates.length - 1] : 0);
	let inlineTxRate = $derived(txRates.length > 0 ? txRates[txRates.length - 1] : 0);

	$effect(() => {
		const id = tunnelId;
		const update = () => {
			const t = getTrafficRates(id);
			rxRates = t.rx;
			txRates = t.tx;
		};
		update();
		return subscribeTraffic(update);
	});

	let initialLoadDone = false;
	$effect(() => {
		const id = tunnelId;
		if (initialLoadDone) return;
		initialLoadDone = true;
		untrack(() => loadHistory(id));
	});

	let isDenseCard = $derived(view === 'cards' || view === 'list');
</script>

<div
	class="card border-{borderState}"
	class:view-compact={view === 'compact'}
	class:view-dense={isDenseCard}
	class:view-list={view === 'list'}
>
	<div class="header" class:header-dense={isDenseCard}>
		{#if isDenseCard}
			<div class="header-dense-body">
				<div class="tunnel-name-row">
					<TunnelTitleRow
						title={tunnel.name}
						dotVariant={statusDot.variant}
						dotPulse={statusDot.pulse}
						dotLabel={statusDot.label}
						dense
						onTitleClick={() => ondetail?.(tunnel.id)}
					/>
				</div>
				<div class="meta-tags-dense">
					<span class="iface-plain-dense" title={`${tunnel.ndmsName} (${tunnel.iface})`}>
						{tunnel.iface || tunnel.ndmsName}
					</span>
					<Badge variant="accent" size="sm">MASQUE</Badge>
					<Badge variant="info" size="sm" mono>{transportLabel}</Badge>
					{#if tunnel.warpPlus}
						<Badge variant="success" size="sm">WARP+</Badge>
					{/if}
					{#if isUnreadable}
						<Badge variant="warning" size="sm">{m.warpscout_masque_unreadable_badge()}</Badge>
					{:else}
						<DefaultRouteBadge defaultRoute={hasDefaultRoute} />
					{/if}
					<WarpAutopilotBadge autopilot={tunnel.warpAutopilot} />
				</div>
			</div>
			<div class="dense-toolbar">
				<div class="dense-toolbar-top">
					<Toggle
						checked={isOn}
						controlled
						onchange={() => onToggleOnOff?.()}
						loading={toggleLoading}
						disabled={toggleLoading || isUnreadable}
						size="sm"
						variant="flip"
						tint={!isUnreadable && !tunnel.running && tunnel.enabled ? (tunnel.lastError ? 'recovering' : 'starting') : undefined}
					/>
				</div>
				{#if tunnel.running}
					<div class="dense-toolbar-bottom">
						<TunnelPingButton
							layout="dense"
							connectivity={probeConnectivity}
							latencyMs={probeLatencyMs}
							checking={probeChecking}
							title={probeTitle}
							onclick={() => void tunnels.probeMasque(tunnel.id)}
						/>
					</div>
				{/if}
			</div>
		{:else}
			<div class="head-left">
				<TunnelTitleRow
					title={tunnel.name}
					dotVariant={statusDot.variant}
					dotPulse={statusDot.pulse}
					dotLabel={statusDot.label}
					onTitleClick={() => ondetail?.(tunnel.id)}
				/>
				<div class="meta-line">
					<span class="iface-name">{tunnel.iface || tunnel.ndmsName}</span>
					<Badge variant="accent" size="sm">MASQUE</Badge>
					<Badge variant="info" size="sm" mono>{transportLabel}</Badge>
					{#if tunnel.warpPlus}
						<Badge variant="success" size="sm">WARP+</Badge>
					{/if}
					{#if isUnreadable}
						<Badge variant="warning" size="sm">{m.warpscout_masque_unreadable_badge()}</Badge>
					{:else}
						<DefaultRouteBadge defaultRoute={hasDefaultRoute} />
					{/if}
					<WarpAutopilotBadge autopilot={tunnel.warpAutopilot} />
				</div>
				{#if effectiveError}
					<span class="status-hint status-hint-left" title={effectiveError}>{effectiveError}</span>
				{/if}
			</div>
			<div class="head-right">
				<div class="led-toggle">
					<Toggle
						checked={isOn}
						controlled
						onchange={() => onToggleOnOff?.()}
						loading={toggleLoading}
						disabled={toggleLoading || isUnreadable}
						variant="flip"
						tint={!isUnreadable && !tunnel.running && tunnel.enabled ? (tunnel.lastError ? 'recovering' : 'starting') : undefined}
					/>
				</div>
				{#if tunnel.running}
					<div class="connectivity-row">
						<TunnelPingButton
							layout="compact"
							connectivity={probeConnectivity}
							latencyMs={probeLatencyMs}
							checking={probeChecking}
							title={probeTitle}
							onclick={() => void tunnels.probeMasque(tunnel.id)}
						/>
					</div>
				{/if}
			</div>
		{/if}
	</div>

	{#if isDenseCard && effectiveError}
		<div class="masque-error" title={effectiveError}>{effectiveError}</div>
	{/if}

	{#if view !== 'list'}
		<div class="details">
			{#if view === 'cards'}
				<div class="details-dense-cols">
					<div class="details-dense-col details-dense-col-lead">
						<div class="kv-stacked-stat">
							<span class="kv-stacked-label">{m.tunnels_card_server()}</span>
							<span class="kv-endpoint">
								<span class="kv-stacked-value truncate" title={showEndpoint ? serverHost : ''}>
									{showEndpoint ? (serverHost || '—') : '•••••••••'}
								</span>
								<button
									type="button"
									class="eye-btn"
									onclick={() => (showEndpoint = !showEndpoint)}
									title={showEndpoint ? m.common_hide() : m.common_show()}
								>
									{#if showEndpoint}
										<Eye size={12} aria-hidden="true" />
									{:else}
										<EyeOff size={12} aria-hidden="true" />
									{/if}
								</button>
							</span>
						</div>
						<div class="kv-stacked-stat">
							<span class="kv-stacked-label">SNI</span>
							<span class="kv-stacked-value" title={tunnel.masque?.sni || ''}>{tunnel.masque?.sni || '—'}</span>
						</div>
						<div class="kv-stacked-stat">
							<span class="kv-stacked-label">IPv4</span>
							<span class="kv-stacked-value">{tunnel.addressV4 || '—'}</span>
						</div>
					</div>
					<div class="details-dense-col details-dense-col-right">
						<div class="kv-stacked-stat">
							<span class="kv-stacked-label">{m.tunnels_card_port()}</span>
							<span class="kv-stacked-value">{serverPort || tunnel.masque?.port || '—'}</span>
						</div>
						<div class="kv-stacked-stat">
							<span class="kv-stacked-label">NDMS / MTU</span>
							<span class="kv-stacked-value">{tunnel.ndmsName || '—'} · 1280</span>
						</div>
						{#if tunnel.running}
							<div class="kv-stacked-stat">
								<span class="kv-stacked-label">Uptime</span>
								<span class="kv-stacked-value">
									{tunnel.startedAt ? formatDuration(secondsSince(tunnel.startedAt)) : '—'}
								</span>
							</div>
						{/if}
					</div>
				</div>
			{:else}
				<div class="kv-row">
					<div class="kv kv-grow">
						<span class="kv-label">{m.tunnels_card_server()}</span>
						<span class="kv-endpoint">
							<span class="kv-value truncate" title={showEndpoint ? serverHost : ''}>
								{showEndpoint ? (serverHost || '—') : '•••••••••'}
							</span>
							<button
								type="button"
								class="eye-btn"
								onclick={() => (showEndpoint = !showEndpoint)}
								title={showEndpoint ? m.common_hide() : m.common_show()}
							>
								{#if showEndpoint}
									<Eye size={14} aria-hidden="true" />
								{:else}
									<EyeOff size={14} aria-hidden="true" />
								{/if}
							</button>
						</span>
					</div>
					<div class="kv kv-shrink">
						<span class="kv-label">{m.tunnels_card_port()}</span>
						<span class="kv-value">{serverPort || tunnel.masque?.port || '—'}</span>
					</div>
				</div>

				<div class="kv-row">
					<div class="kv kv-grow">
						<span class="kv-label">SNI · NDMS</span>
						<span class="kv-value truncate" title={`${tunnel.masque?.sni ?? ''} · ${tunnel.ndmsName}`}>
							{tunnel.masque?.sni || '—'} <span class="kv-secondary">({tunnel.ndmsName} · MTU 1280)</span>
						</span>
					</div>
				</div>

				<div class="kv-row">
					<div class="kv kv-grow">
						<span class="kv-label">IPv4</span>
						<span class="kv-value">{tunnel.addressV4 || '—'}</span>
					</div>
					{#if tunnel.running}
						<div class="kv kv-grow kv-right">
							<span class="kv-label">Uptime</span>
							<span class="kv-value">
								{tunnel.startedAt ? formatDuration(secondsSince(tunnel.startedAt)) : '—'}
							</span>
						</div>
					{/if}
				</div>
			{/if}
		</div>
	{/if}

	<div class="actions">
		<TunnelListActions
			variant="labeled"
			editHref="/diagnostics?tab=warpscout"
			editTitle={m.tunnels_masque_edit_title()}
			onTest={isUnreadable ? undefined : () => (diagnosticsOpen = true)}
			onDelete={() => ondelete?.()}
			deleteDisabled={deleteLoading}
			deleteTitle={m.tunnels_delete_tunnel_title({ name: tunnel.name })}
			deleting={deleteLoading}
		/>
	</div>

	{#if view !== 'list' && tunnel.running}
		{#if view === 'cards'}
			<button
				type="button"
				class="traffic-inline"
				onclick={() => ondetail?.(tunnel.id)}
				title={m.tunnels_card_open_traffic_chart()}
			>
				<TrafficSparkline rxData={rxRates} txData={txRates} responsive height={22} />
				<div class="traffic-inline-rates">
					<span class="traffic-inline-rate rx">↓ {formatBitRate(inlineRxRate)}</span>
					<span class="traffic-inline-rate tx">↑ {formatBitRate(inlineTxRate)}</span>
				</div>
			</button>
		{:else}
			<TrafficChart
				{rxRates}
				{txRates}
				rxTotal={tunnel.rxBytes ?? 0}
				txTotal={tunnel.txBytes ?? 0}
				height={chartHeight}
				onclick={() => ondetail?.(tunnel.id)}
			/>
		{/if}
	{/if}
</div>

<TunnelDiagnosticsModal
	open={diagnosticsOpen}
	kind="masque"
	targetId={tunnel.id}
	displayName={tunnel.name}
	subject="tunnel"
	onclose={() => (diagnosticsOpen = false)}
/>

<style>
	.card {
		display: flex;
		flex-direction: column;
		gap: 12px;
		padding: 14px 16px;
		background: var(--color-bg-secondary);
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
		transition: border-color var(--t-fast) ease;
	}

	.card.border-running { border-color: var(--color-success-border); }
	.card.border-recovering { border-color: var(--color-broken-border); }
	.card.border-transitional { border-color: var(--color-warning-border); }
	.card.border-disabled { border-color: var(--color-text-muted); }

	.card.view-compact {
		gap: 10px;
		padding: 12px 14px;
	}

	.card.view-dense {
		gap: 8px;
		padding: 10px 12px;
	}

	.card.view-dense .details {
		gap: 6px;
		padding: 4px 0;
	}

	.header {
		display: flex;
		justify-content: space-between;
		align-items: flex-start;
		gap: 10px;
	}

	.header.header-dense {
		display: grid;
		grid-template-columns: minmax(0, 1fr) auto;
		align-items: flex-start;
		gap: 4px;
	}

	.header-dense-body {
		display: flex;
		flex-direction: column;
		gap: 1px;
		min-width: 0;
	}

	.tunnel-name-row {
		display: flex;
		align-items: center;
		gap: 5px;
		min-width: 0;
		overflow: hidden;
	}

	.meta-tags-dense {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		margin-top: 3px;
		gap: 3px;
		min-width: 0;
		overflow: hidden;
	}

	.card.view-dense .meta-tags-dense :global(.badge) {
		font-size: 9px;
		padding: 1px 5px;
		line-height: 1.3;
		flex-shrink: 0;
	}

	.iface-plain-dense {
		font-size: 9px;
		font-weight: 500;
		font-family: var(--font-mono);
		color: var(--color-text-muted);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		flex-shrink: 1;
		min-width: 0;
	}

	.dense-toolbar {
		display: flex;
		flex-direction: column;
		align-items: flex-end;
		flex-shrink: 0;
	}

	.dense-toolbar-top {
		display: flex;
		align-items: center;
		gap: 8px;
	}

	.dense-toolbar-bottom {
		display: flex;
		align-items: center;
	}

	.card.view-dense .dense-toolbar-bottom :global(.ping-btn) {
		max-width: 5.5rem;
		white-space: normal;
		text-align: right;
		line-height: 1.15;
	}

	.card.view-compact .connectivity-row :global(.ping-btn) {
		max-width: 8rem;
		white-space: normal;
		text-align: right;
		line-height: 1.2;
	}

	.connectivity-row {
		display: flex;
		align-items: center;
		gap: 5px;
	}

	.head-left {
		display: flex;
		flex-direction: column;
		gap: 4px;
		min-width: 0;
	}

	.meta-line {
		display: flex;
		align-items: center;
		gap: 6px;
		flex-wrap: wrap;
	}

	.iface-name {
		font-size: 11px;
		font-family: var(--font-mono);
		color: var(--color-text-muted);
	}

	.head-right {
		display: flex;
		flex-direction: column;
		align-items: flex-end;
		gap: 4px;
		flex-shrink: 0;
	}

	.led-toggle {
		display: flex;
		align-items: center;
		gap: 8px;
	}

	.status-hint-left {
		font-size: 11px;
		color: var(--color-broken);
		display: -webkit-box;
		-webkit-line-clamp: 2;
		line-clamp: 2;
		-webkit-box-orient: vertical;
		overflow: hidden;
		overflow-wrap: anywhere;
		max-width: 100%;
	}

	.masque-error {
		font-size: 10px;
		line-height: 1.25;
		color: var(--color-broken);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.details {
		display: flex;
		flex-direction: column;
		gap: 10px;
		padding: 8px 0;
		border-top: 1px solid var(--color-border);
		border-bottom: 1px solid var(--color-border);
	}

	.card.view-compact .details {
		gap: 8px;
		padding: 6px 0;
	}

	.details-dense-cols {
		display: grid;
		grid-template-columns: minmax(0, 1fr) 6.5rem;
		gap: 10px 12px;
		align-items: start;
	}

	.details-dense-col {
		display: flex;
		flex-direction: column;
		gap: 6px;
		min-width: 0;
	}

	.details-dense-col-right {
		width: 100%;
		overflow: hidden;
	}

	.kv-stacked-stat {
		display: flex;
		flex-direction: column;
		gap: 1px;
		min-width: 0;
	}

	.kv-stacked-label {
		font-size: 9px;
		text-transform: uppercase;
		letter-spacing: 0.04em;
		color: var(--color-text-muted);
		line-height: 1.2;
	}

	.kv-stacked-value {
		font-size: 10px;
		font-family: var(--font-mono);
		color: var(--color-text-secondary);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		line-height: 1.25;
	}

	.kv-row {
		display: flex;
		gap: 14px;
		align-items: flex-start;
	}

	.kv {
		display: flex;
		flex-direction: column;
		gap: 2px;
		min-width: 0;
	}

	.kv-grow { flex: 1; }
	.kv-shrink { flex-shrink: 0; }
	.kv-right { align-items: flex-end; }

	.kv-label {
		font-size: 10px;
		text-transform: uppercase;
		letter-spacing: 0.04em;
		color: var(--color-text-muted);
	}

	.kv-value {
		font-size: 12px;
		font-family: var(--font-mono);
		color: var(--color-text-secondary);
	}

	.kv-secondary {
		color: var(--color-text-muted);
	}

	.kv-endpoint {
		display: flex;
		align-items: center;
		gap: 4px;
		min-width: 0;
	}

	.eye-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		padding: 2px;
		border: none;
		background: none;
		color: var(--color-text-muted);
		cursor: pointer;
		border-radius: var(--radius-sm);
		flex-shrink: 0;
		transition: color var(--t-fast) ease;
	}

	.eye-btn:hover {
		color: var(--color-text-secondary);
	}

	.truncate {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.traffic-inline {
		display: flex;
		align-items: center;
		gap: 0.45rem;
		width: 100%;
		min-width: 0;
		padding: 5px 6px;
		margin: 0;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-sm);
		background: var(--color-bg-secondary);
		cursor: pointer;
		font: inherit;
		color: inherit;
		text-align: left;
		transition: background var(--t-fast) ease, border-color var(--t-fast) ease;
	}

	.traffic-inline :global(svg.responsive) {
		flex: 1 1 auto;
		width: 100%;
		min-width: 0;
	}

	.traffic-inline:hover {
		background: var(--color-bg-hover);
		border-color: var(--color-border-hover);
	}

	.traffic-inline:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: 2px;
	}

	.traffic-inline-rates {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: 0.08rem;
		padding-block: 3px;
		min-width: 0;
		flex-shrink: 0;
		font-size: 10px;
		line-height: 1.15;
		font-family: var(--font-mono);
		font-variant-numeric: tabular-nums;
	}

	.traffic-inline-rate.rx {
		color: var(--color-accent);
	}

	.traffic-inline-rate.tx {
		color: var(--color-success);
	}
</style>
