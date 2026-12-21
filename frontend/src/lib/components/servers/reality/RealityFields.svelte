<script lang="ts">
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { Button, Input, RadioGroup } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import type { XrayRealityState, XrayRealityTransport, XrayRealityDestCheck } from '$lib/types/xray';
	import { CheckCircle2, AlertTriangle, ShieldCheck, RefreshCw } from 'lucide-svelte';
	import { realityDestIsIp } from '../xrayEndpointModel';
	import PortField from '../PortField.svelte';

	/**
	 * Shared form for the direct VLESS + REALITY route (white-IP routers).
	 * Used by the "Маршрут VLESS" modal in the server card and by the setup wizard.
	 */
	interface Props {
		rs: XrayRealityState | null;
		port: number;
		transport: XrayRealityTransport;
		dest: string;
		serverName?: string;
		publicHost?: string;
		/** Show the optional "address for links" override. */
		showPublicHost?: boolean;
		/** Show the transport selector (TCP / XHTTP). */
		showTransport?: boolean;
		/** Error shown when publicHost points to a cloud-only KeenDNS domain. */
		cloudHostError?: string;
		/** Required prompt when router is behind CGNAT and manual external host must be provided. */
		publicHostRequiredHint?: string;
		/** Optional switch-to-domain action shown inside cloudHostError. */
		onswitchtovlessdomain?: () => void;
		/** Текущий порт диспетчера — в списке занятых портов (его можно сменить с 9009). */
		dispatcherPort?: number;
		/** Visual container surface context. */
		surface?: 'inset' | 'modal';
		/** Called after a WAN re-check so the parent can store fresh state. */
		onrefreshed?: (rs: XrayRealityState) => void;
	}

	let {
		rs,
		port = $bindable(2053),
		transport = $bindable('tcp'),
		dest = $bindable('www.microsoft.com:443'),
		serverName = $bindable(''),
		publicHost = $bindable(''),
		showPublicHost = true,
		showTransport = true,
		cloudHostError = '',
		publicHostRequiredHint = '',
		onswitchtovlessdomain,
		dispatcherPort = 9009,
		surface = 'inset',
		onrefreshed
	}: Props = $props();

	let destCheck = $state<XrayRealityDestCheck | null>(null);
	let destChecking = $state(false);
	let netRefreshing = $state(false);

	const net = $derived(rs?.network ?? null);
	const busy = $derived(
		['443', '1099', '8443', '9007–9009', '51820', ...(dispatcherPort >= 9007 && dispatcherPort <= 9009 ? [] : [String(dispatcherPort)])].join(', '),
	);

	function destHost(d: string): string {
		const v = (d || '').trim().replace(/^https?:\/\//, '').replace(/\/.*$/, '');
		const idx = v.lastIndexOf(':');
		return idx > 0 ? v.slice(0, idx) : v;
	}

	// Новый сайт вручную: SNI, выведенный из прежнего сайта, очищается (как у
	// кнопок-пресетов) — поле показывает то, что запишется; свой SNI остаётся.
	// Для IP-адреса бэкенд SNI не выводит — подсказка с IP ввела бы в заблуждение.
	const sniRequired = $derived(realityDestIsIp(dest));

	function setDest(next: string): void {
		if (serverName.trim() === destHost(dest)) serverName = '';
		dest = next;
		destCheck = null;
	}

	async function checkDest() {
		destChecking = true;
		destCheck = null;
		try {
			destCheck = await api.checkXrayRealityDest(dest.trim(), serverName.trim() || undefined);
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.servers_xray_reality_check_failed());
		} finally {
			destChecking = false;
		}
	}

	async function refreshNet() {
		netRefreshing = true;
		try {
			const fresh = await api.getXrayReality(true);
			onrefreshed?.(fresh);
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.servers_xray_reality_wan_check_failed());
		} finally {
			netRefreshing = false;
		}
	}
</script>

<div class="rf" class:rf-modal={surface === 'modal'}>
	<div class="rf-banner" class:ok={net?.white_ip} class:warn={!net?.white_ip}>
		{#if !net}
			<AlertTriangle size={15} class="rf-banner-icon" />
			<span class="rf-banner-text">{m.servers_xray_reality_ip_unchecked()}</span>
		{:else if net.white_ip}
			<CheckCircle2 size={15} class="rf-banner-icon" />
			<span class="rf-banner-text">
				{m.servers_xray_reality_white_ip()} <b class="mono">{net.external_ip || net.wan_address}</b>{net.keendns_domain ? m.servers_xray_reality_keendns_links({ domain: net.keendns_domain }) : ''}
			</span>
		{:else}
			<AlertTriangle size={15} class="rf-banner-icon" />
			<span class="rf-banner-text">{m.servers_xray_reality_no_white_ip({ reason: net.reason || m.servers_xray_reality_unreachable() })}</span>
		{/if}
		<button type="button" class="rf-link" onclick={refreshNet} disabled={netRefreshing}>
			<RefreshCw size={12} />{netRefreshing ? m.servers_xray_checking() : m.common_check()}
		</button>
	</div>

	{#if showTransport}
		<RadioGroup
			label={m.servers_xray_reality_transport()}
			name="rf-transport"
			value={transport}
			options={[
				{ value: 'tcp', label: m.servers_xray_reality_tcp_title(), help: m.servers_xray_reality_tcp_desc() },
				{ value: 'xhttp', label: 'XHTTP (stream-one)', help: m.servers_xray_reality_xhttp_desc() },
			]}
			onchange={(v) => (transport = v)}
		/>
	{/if}

	<div class="rf-row">
		<PortField
			label={m.servers_xray_reality_port()}
			help={m.servers_xray_reality_port_hint({ free: (rs?.port_candidates ?? [2053, 2083, 2087, 2096]).slice(0, 6).join(', '), busy })}
			min="1024"
			bind:value={port}
		/>
		{#if showPublicHost}
			<div class="rf-field">
				<Input
					label={m.servers_xray_reality_public_host()}
					help={m.servers_xray_reality_public_host_hint()}
					placeholder={net?.public_host || m.servers_xray_auto()}
					spellcheck={false}
					error={cloudHostError || publicHostRequiredHint || undefined}
					fullWidth
					bind:value={publicHost}
				/>
				{#if cloudHostError && onswitchtovlessdomain}
					<div>
						<Button variant="primary" size="sm" onclick={onswitchtovlessdomain}>
							{m.servers_ext_wiz_s2_switch_vless_domain()}
						</Button>
					</div>
				{/if}
			</div>
		{/if}
	</div>

	<div class="rf-field">
		<div class="rf-dest-row">
			<Input
				label={m.servers_xray_reality_dest()}
				help={m.servers_xray_reality_dest_hint()}
				spellcheck={false}
				fullWidth
				value={dest}
				oninput={setDest}
			/>
			<Button variant="secondary" size="sm" onclick={checkDest} disabled={destChecking || !dest.trim()}>
				<ShieldCheck size={14} class="rf-btn-icon" />
				{destChecking ? m.servers_xray_checking() : m.common_check()}
			</Button>
		</div>
		<div class="rf-chips">
			{#each rs?.dest_presets ?? [] as p (p)}
				<button
					type="button"
					class="rf-chip"
					class:active={dest === p}
					onclick={() => {
						dest = p;
						serverName = '';
						destCheck = null;
					}}
				>
					{destHost(p)}
				</button>
			{/each}
		</div>
		{#if destCheck}
			<div class="rf-banner" class:ok={destCheck.ok} class:warn={!destCheck.ok}>
				{#if destCheck.ok}
					<CheckCircle2 size={15} class="rf-banner-icon" />
					<span class="rf-banner-text">{m.servers_xray_reality_dest_ok({ dest: destCheck.dest, h2: destCheck.h2 ? '✓' : m.servers_xray_reality_h2_missing(), ms: destCheck.latency_ms })}</span>
				{:else}
					<AlertTriangle size={15} class="rf-banner-icon" />
					<span class="rf-banner-text">{m.servers_xray_reality_dest_bad({ dest: destCheck.dest, error: destCheck.error || m.servers_xray_reality_dest_bad_default() })}</span>
				{/if}
			</div>
		{/if}
	</div>

	<div class="rf-field">
		<Input
			label="SNI (serverName)"
			help={m.servers_xray_reality_sni_hint()}
			placeholder={sniRequired ? '' : destHost(dest)}
			spellcheck={false}
			fullWidth
			bind:value={serverName}
		/>
		{#if sniRequired && !serverName.trim()}
			<span class="field-callout-warn">{m.servers_xray_reality_sni_required_ip()}</span>
		{/if}
	</div>
</div>

<style>
	.rf {
		display: flex;
		flex-direction: column;
		gap: 12px;
	}
	.rf-field {
		display: flex;
		flex-direction: column;
		gap: 5px;
		min-width: 0;
	}
	.rf-row {
		display: grid;
		grid-template-columns: 1fr 1fr;
		gap: 12px;
	}
	@media (max-width: 640px) {
		.rf-row {
			grid-template-columns: 1fr;
		}
	}
	.mono {
		font-family: var(--font-mono);
	}
	.rf-dest-row {
		display: flex;
		gap: 8px;
		align-items: flex-end;
	}
	.rf-dest-row :global(.rf-btn-icon) {
		flex-shrink: 0;
	}
	.rf-chips {
		display: flex;
		flex-wrap: wrap;
		gap: 6px;
	}
	.rf-chip {
		font-size: 11.5px;
		font-family: var(--font-mono);
		padding: 4px 10px;
		border-radius: var(--radius-sm);
		border: 1px solid var(--color-border);
		background: var(--color-bg-secondary);
		color: var(--color-text-secondary);
		cursor: pointer;
		transition: all var(--t-fast) ease;
	}
	.rf.rf-modal .rf-chip {
		background: var(--color-bg-primary);
	}
	.rf-chip:hover {
		border-color: var(--color-accent);
		color: var(--color-text-primary);
	}
	.rf-chip.active,
	.rf.rf-modal .rf-chip.active {
		border-color: var(--color-accent);
		background: var(--color-accent-tint);
		color: var(--color-accent);
	}
	.rf-banner {
		display: flex;
		align-items: flex-start;
		gap: 8px;
		flex-wrap: nowrap;
		font-size: 12px;
		line-height: 1.4;
		padding: 8px 10px;
		border-radius: var(--radius-sm);
		border: 1px solid var(--color-border);
		color: var(--color-text-primary);
	}
	.rf-banner :global(.rf-banner-icon) {
		flex-shrink: 0;
		margin-top: 2px;
	}
	.rf-banner-text {
		flex: 1;
		min-width: 0;
	}
	@media (max-width: 480px) {
		.rf-banner {
			flex-wrap: wrap;
		}
	}
	.rf-banner.ok {
		border-color: var(--color-success-border);
		background: var(--color-success-tint);
	}
	.rf-banner.warn {
		border-color: var(--color-warning-border);
		background: var(--color-warning-tint);
	}
	.rf-banner.ok :global(.rf-banner-icon) {
		color: var(--color-success);
		flex-shrink: 0;
	}
	.rf-banner.warn :global(.rf-banner-icon) {
		color: var(--color-warning);
		flex-shrink: 0;
	}
	.rf-link {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		margin-left: auto;
		flex-shrink: 0;
		white-space: nowrap;
		background: none;
		border: none;
		padding: 0;
		color: var(--color-accent);
		font-size: 12px;
		font-weight: 500;
		cursor: pointer;
	}
	.rf-link:hover:not(:disabled) {
		text-decoration: underline;
	}
	.rf-link:disabled {
		opacity: 0.5;
		cursor: not-allowed;
	}
</style>
