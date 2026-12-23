<script lang="ts">
	// Страница VLESS в виде роутера: плашки недоступности, «не настроен» с
	// мастером, раздел «Сервер» (строки, ссылки, точки входа, клиенты) и окна.
	// Статус приходит со страницы (IngressData); конфиг, Reality и разведку
	// мастера раздел читает сам, по servers.ingress перечитывает конфиг и Reality.
	import { onMount, untrack } from 'svelte';
	import { api } from '$lib/api/client';
	import { onResourceInvalidated } from '$lib/stores/storeRegistry';
	import { m, formatLocale } from '$lib/i18n';
	import { notifications } from '$lib/stores/notifications';
	import { failure, notifyActionFailure } from '$lib/utils/failure';
	import {
		lastServerVerification,
		recordServerVerification,
		pickFresherVerificationReport,
		clearServerVerification,
	} from '$lib/stores/serverVerification';
	import { LoadError } from '$lib/components/layout';
	import { Badge, Button, Modal } from '$lib/components/ui';
	import type { XrayClient, XrayStatus } from '$lib/types';
	import type { VerificationReport } from '$lib/types/serverWizard';
	import XrayShareModal from '../XrayShareModal.svelte';
	import XrayAutoTunnelModal from '../XrayAutoTunnelModal.svelte';
	import XrayEgressModal from '../XrayEgressModal.svelte';
	import XrayAddClientModal from '../XrayAddClientModal.svelte';
	import XrayResetModal from '../XrayResetModal.svelte';
	import ExternalAccessWizard from '../external-access/ExternalAccessWizard.svelte';
	import ConnectionChecks from '../wizard/ConnectionChecks.svelte';
	import {
		EXTERNAL_ACCESS_LABELS,
		formatXrayEgressLabel,
		formatShortEgressSummary,
		isLegacySocksEgress,
	} from '../external-access/connectionLabels';
	import { computeConfigFingerprint } from '../external-access/externalAccessModel';
	import VlessClientsTable from './VlessClientsTable.svelte';
	import VlessEndpointEditor from './VlessEndpointEditor.svelte';
	import VlessEndpointsTable from './VlessEndpointsTable.svelte';
	import VlessSettingsEditor from './VlessSettingsEditor.svelte';
	import { loadVlessData, type VlessData, type VlessEndpointTarget } from './vlessData';

	interface Props {
		status: XrayStatus;
		/** Перечитать статус (IngressData.loadXray). */
		onrefresh: () => void | Promise<void>;
	}

	let { status, onrefresh }: Props = $props();

	let data = $state<VlessData | null>(null);
	let loadError = $state.raw<unknown>(null);
	// Ответ устаревшего чтения не перетирает более свежий.
	let seq = 0;

	async function load(): Promise<void> {
		const my = ++seq;
		try {
			const d = await loadVlessData();
			if (my !== seq) return;
			data = d;
			loadError = null;
		} catch (e) {
			if (my === seq) loadError = e;
		}
	}

	// Конфиг и Reality — то, что меняют правки и рантайм; разведку мастера не повторяем.
	async function reload(): Promise<void> {
		// Первая загрузка ещё идёт: перечитать целиком, иначе её ответ отброшен, а этот некуда положить.
		if (!data) return load();
		const my = ++seq;
		try {
			const [config, realityState] = await Promise.all([
				api.getXrayServerConfig(),
				api.getXrayReality(false).catch(() => data?.context.realityState ?? null),
			]);
			if (my !== seq || !data) return;
			data = { ...data, context: { ...data.context, config, endpoints: config.endpoints ?? [], realityState } };
		} catch {
			// Прежние данные остаются; следующая подсказка перечитает снова.
		}
	}

	/** Своя правка прошла: перечитать конфиг и статус (клиенты — в статусе). */
	function changed(): void {
		void reload();
		void onrefresh();
	}

	onMount(() => {
		void load();
		return onResourceInvalidated('servers.ingress', () => void reload());
	});

	const ctx = $derived(data?.context ?? null);
	const config = $derived(ctx?.config ?? null);
	const clients = $derived<XrayClient[]>(status.clients ?? config?.clients ?? []);
	const hasReality = $derived(Boolean(ctx?.realityState?.settings?.public_key || ctx?.realityState?.settings?.enabled));
	const isConfigured = $derived(
		Boolean(config?.enabled || status.running || config?.public_domain?.trim() || clients.length > 0 || hasReality),
	);

	const tunnelInterfaces = $derived(
		(data?.egressOptions ?? []).filter((o) => o.kind === 'interface' && o.iface && o.iface !== 'direct'),
	);
	const legacyEgress = $derived(isLegacySocksEgress(config?.outbound_mode, config?.outbound_socks_port));
	const currentEgress = $derived.by(() => {
		const iface = (config?.outbound_interface || '').trim();
		if (!iface || config?.outbound_mode !== 'interface') return undefined;
		return tunnelInterfaces.find((t) => t.iface === iface || t.id === iface);
	});
	const egressUnavailable = $derived(Boolean(currentEgress && !currentEgress.available));
	const shortEgress = $derived.by(() => {
		const iface = config?.outbound_interface || '';
		const found = iface ? tunnelInterfaces.find((t) => t.iface === iface || t.id === iface) : undefined;
		return formatShortEgressSummary(
			formatXrayEgressLabel({
				outboundMode: config?.outbound_mode,
				outboundInterface: iface,
				outboundSocksPort: config?.outbound_socks_port,
				tunnelName: found?.name,
			}),
		);
	});

	const fingerprint = $derived(
		computeConfigFingerprint({
			xrayConfig: config,
			xrayStatus: status,
			xrayTuning: ctx?.tuning ?? null,
			tgConfig: null,
			tgStatus: null,
			dispatcherConfig: null,
		}),
	);

	// Быстрая проверка: итог в строке «Проверка», подробности — в окне.
	let checking = $state(false);
	let report = $state<VerificationReport | null>(null);
	let checkError = $state.raw<unknown>(null);

	$effect(() => {
		const shared = $lastServerVerification.xray;
		if (!shared) return;
		const cur = untrack(() => report);
		const next = pickFresherVerificationReport(shared, cur);
		if (next && next !== cur) {
			report = next;
			checkError = null;
		}
	});

	async function runCheck(): Promise<void> {
		checking = true;
		checkError = null;
		try {
			const res = await api.verifyWizard('xray');
			report = res;
			recordServerVerification('xray', res);
		} catch (e) {
			checkError = e;
		} finally {
			checking = false;
		}
	}

	const checkFailure = $derived(checkError ? failure(checkError) : null);
	const checkText = $derived.by(() => {
		if (checking) return m.servers_vless_check_running();
		if (checkFailure) return m.servers_vless_check_error({ error: checkFailure.reason });
		if (!report) return m.servers_vless_check_never();
		let time = '';
		try {
			time = new Date(report.checked_at).toLocaleTimeString(formatLocale(), { hour: '2-digit', minute: '2-digit' });
		} catch {
			// Время не разобралось — итог без него.
		}
		if (report.overall_status === 'ok') return m.servers_vless_check_ok({ time });
		if (report.overall_status === 'warning') return m.servers_vless_check_warning({ time });
		return m.servers_vless_check_blocked({ time });
	});

	const checkWarn = $derived(
		!checking && !checkFailure && (report?.overall_status === 'warning' || report?.overall_status === 'blocked'),
	);

	const needsCheck = $derived(
		Boolean(
			!status.installed ||
				status.unavailable_reason ||
				status.recovery_required ||
				legacyEgress ||
				egressUnavailable ||
				report?.overall_status === 'blocked' ||
				(config && status.running && !config.public_domain?.trim() && !ctx?.realityState?.settings?.enabled),
		),
	);
	const badge = $derived<{ state: 'ok' | 'off' | 'warn'; text: string }>(
		needsCheck
			? { state: 'warn', text: EXTERNAL_ACCESS_LABELS.statusNeedsCheck }
			: status.running
				? { state: 'ok', text: EXTERNAL_ACCESS_LABELS.statusRunning }
				: { state: 'off', text: EXTERNAL_ACCESS_LABELS.statusStopped },
	);
	const core = $derived(
		`${status.backend || 'awgm-xhttpd'}${status.version ? ` v${status.version.replace(/^awgm-xhttpd\s+/i, '')}` : ''}${status.running && status.pid ? ` · PID ${status.pid}` : ''}`,
	);

	let acting = $state(false);
	async function action(kind: 'start' | 'stop' | 'restart'): Promise<void> {
		acting = true;
		try {
			const st = await api.xrayServerAction(kind);
			notifications.success(
				kind === 'restart' ? m.servers_xray_restarted() : st.running ? m.servers_xray_started() : m.servers_xray_stopped(),
			);
			changed();
		} catch (e) {
			notifyActionFailure(kind === 'restart' ? m.servers_xray_restart_failed() : m.servers_xray_control_failed(), e);
		} finally {
			acting = false;
		}
	}

	// Окна.
	let wizardOpen = $state(false);
	let settingsOpen = $state(false);
	let egressOpen = $state(false);
	let resetOpen = $state(false);
	let checkOpen = $state(false);
	let addClientOpen = $state(false);
	let endpointTarget = $state<VlessEndpointTarget | null>(null);
	let shareOpen = $state(false);
	let autoTunnelOpen = $state(false);
	let activeClientId = $state('');
	let activeClientRemark = $state('');

	function openShare(c: XrayClient): void {
		activeClientId = c.id;
		activeClientRemark = c.remark;
		shareOpen = true;
	}

	function openAutoTunnel(c: XrayClient): void {
		activeClientId = c.id;
		activeClientRemark = c.remark;
		autoTunnelOpen = true;
	}

	function retry(): void {
		void onrefresh();
		void load();
	}

	/** Сброс прошёл: прежняя проверка и Reality больше не актуальны. */
	async function afterReset(): Promise<void> {
		report = null;
		checkError = null;
		clearServerVerification('xray');
		await load();
		await onrefresh();
	}

	function afterWizard(): void {
		void load();
		void onrefresh();
	}
</script>

{#if !status.installed}
	<div class="kv-plate">
		<b>{m.servers_vless_not_installed_title()}</b>
		<span>{status.unavailable_reason || status.error || m.servers_vless_not_installed_desc()}</span>
		<div class="kv-links"><button type="button" class="kv-link" onclick={retry}>{m.common_retry()}</button></div>
	</div>
{:else if status.unavailable_reason}
	<div class="kv-plate">
		<b>{m.servers_xray_daemon_unavailable()}</b>
		<span>{status.unavailable_reason}</span>
		<div class="kv-links"><button type="button" class="kv-link" onclick={retry}>{m.common_retry()}</button></div>
	</div>
{/if}
{#if status.recovery_required}
	<div class="kv-plate">
		<b>{m.servers_xray_recovery_title()}</b>
		<span>{status.recovery_reason || m.servers_xray_recovery_desc()}</span>
		<div class="kv-links">
			<button type="button" class="kv-link kv-link-danger" onclick={() => (resetOpen = true)}>
				{m.server_reset_confirm_button()}
			</button>
		</div>
	</div>
{/if}

{#if !status.installed}
	<!-- Без пакета — только плашка «не установлен» выше. -->
{:else if !data}
	{#if loadError}
		<LoadError title={m.servers_xray_load_failed()} error={loadError} onretry={load} />
	{:else}
		<div class="kv-section" role="status" aria-label={m.servers_xray_loading()}>
			<div class="skeleton" style="height: 1.25rem; width: 35%; margin-bottom: 14px;"></div>
			{#each [60, 45, 55] as w (w)}
				<div class="skeleton" style="height: 0.875rem; width: {w}%; margin-bottom: 10px;"></div>
			{/each}
			<div class="skeleton" style="height: 6rem; width: 100%; margin-top: 16px;"></div>
		</div>
	{/if}
{:else if !isConfigured}
	<div class="kv-plate">
		<b>{m.servers_vless_unconfigured()}</b>
		<span>{m.servers_xray_unconfigured_desc()}</span>
		<div class="kv-actions">
			<Button variant="primary" size="sm" onclick={() => (wizardOpen = true)}>{m.servers_xray_setup_connection()}</Button>
			<button type="button" class="kv-link" onclick={() => (settingsOpen = true)}>{m.servers_xray_manual_settings()}</button>
		</div>
	</div>
{:else if ctx && config}
	<section class="kv-section">
		<h2 class="kv-title vless-head">
			{m.servers_vless_server_title()}
			<Badge state={badge.state}>{badge.text}</Badge>
		</h2>
		<div class="kv-row">
			<span class="kv-label">{m.servers_xray_strip_egress()}</span>
			<span class="kv-value">
				{shortEgress}{config.allow_lan ? m.servers_xray_lan_open_suffix() : ''}
				{#if egressUnavailable}
					<Badge state="warn">{m.servers_xray_tunnel_unavailable()}</Badge>
				{:else if legacyEgress}
					<Badge state="warn">{m.servers_xray_choice_required()}</Badge>
				{/if}
			</span>
		</div>
		<div class="kv-row">
			<span class="kv-label">{m.servers_vless_row_check()}</span>
			<span class="kv-value">
				{#if checkWarn}<Badge state="warn">{checkText}</Badge>{:else}{checkText}{/if}
				<button type="button" class="kv-link" onclick={() => (checkOpen = true)}>{m.servers_xray_details()}</button>
				{#if checkFailure?.details}
					<details class="check-raw">
						<summary>{m.failure_details()}</summary>
						{checkFailure.details}
					</details>
				{/if}
			</span>
		</div>
		<div class="kv-row">
			<span class="kv-label">{m.servers_xray_strip_core()}</span>
			<span class="kv-value kv-mono">{core}</span>
		</div>
		<div class="kv-links">
			<button type="button" class="kv-link" onclick={() => (settingsOpen = true)}>{m.servers_xray_settings()}</button>
			<button type="button" class="kv-link" disabled={checking} onclick={runCheck}>{m.common_check()}</button>
			<button type="button" class="kv-link" onclick={() => (egressOpen = true)}>{m.servers_vless_link_egress()}</button>
			<button type="button" class="kv-link" disabled={acting} onclick={() => action(status.running ? 'stop' : 'start')}>
				{status.running ? m.common_stop() : m.common_start()}
			</button>
			<button type="button" class="kv-link" disabled={acting} onclick={() => action('restart')}>{m.common_restart()}</button>
			<button type="button" class="kv-link kv-link-danger" disabled={acting} onclick={() => (resetOpen = true)}>
				{m.server_reset_confirm_button()}
			</button>
		</div>

		<VlessEndpointsTable
			{config}
			endpoints={ctx.endpoints}
			tuning={ctx.tuning}
			realityState={ctx.realityState}
			onadd={() => (endpointTarget = { kind: 'new' })}
			onedit={(t) => (endpointTarget = t)}
			onchanged={changed}
		/>
		<VlessClientsTable
			{clients}
			onadd={() => (addClientOpen = true)}
			onshare={openShare}
			onautotunnel={openAutoTunnel}
			onchanged={changed}
		/>
	</section>
{/if}

{#if settingsOpen && config}
	<VlessSettingsEditor
		{config}
		{status}
		shortEgressSummary={shortEgress}
		{fingerprint}
		onopenwizard={() => {
			settingsOpen = false;
			wizardOpen = true;
		}}
		onclose={() => (settingsOpen = false)}
		onsaved={changed}
	/>
{/if}

{#if egressOpen && config}
	<XrayEgressModal
		{config}
		{tunnelInterfaces}
		hasLegacySocksEgress={legacyEgress}
		currentEgressUnavailable={egressUnavailable}
		onclose={() => (egressOpen = false)}
		onsaved={changed}
	/>
{/if}

{#if endpointTarget && ctx}
	<VlessEndpointEditor
		target={endpointTarget}
		context={ctx}
		onclose={() => (endpointTarget = null)}
		onsaved={changed}
	/>
{/if}

{#if addClientOpen}
	<XrayAddClientModal onclose={() => (addClientOpen = false)} onadded={changed} />
{/if}

{#if resetOpen}
	<XrayResetModal onclose={() => (resetOpen = false)} ondone={afterReset} />
{/if}

{#if checkOpen}
	<Modal
		open
		title={m.servers_vless_check_title()}
		description={m.servers_vless_check_desc()}
		variant="editor"
		width="min(80vw, 760px)"
		onclose={() => (checkOpen = false)}
	>
		<ConnectionChecks kind="xray" currentFingerprint={fingerprint} dispatcherPort={config?.dispatcher_port || undefined} />
		{#snippet actions()}
			<Button variant="ghost" onclick={() => (checkOpen = false)}>{m.common_close()}</Button>
		{/snippet}
	</Modal>
{/if}

<XrayShareModal
	bind:open={shareOpen}
	bind:clientId={activeClientId}
	bind:clientRemark={activeClientRemark}
	{clients}
	endpoints={ctx?.endpoints ?? []}
	allowLan={Boolean(config?.allow_lan)}
	publicDomain={config?.public_domain || ''}
	onclose={() => (shareOpen = false)}
/>

<XrayAutoTunnelModal
	bind:open={autoTunnelOpen}
	clientId={activeClientId}
	clientRemark={activeClientRemark}
	endpoints={ctx?.endpoints ?? []}
	onclose={() => (autoTunnelOpen = false)}
/>

<ExternalAccessWizard
	bind:open={wizardOpen}
	initialKind="xray"
	onclose={() => {
		wizardOpen = false;
		afterWizard();
	}}
	onapplied={afterWizard}
	onsettled={afterWizard}
/>

<style>
	.vless-head {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 10px;
		margin-bottom: 8px;
	}

	.check-raw {
		flex-basis: 100%;
		font-size: 12px;
		overflow-wrap: anywhere;
		color: var(--color-text-muted);
	}

	.check-raw summary {
		cursor: pointer;
	}
</style>
