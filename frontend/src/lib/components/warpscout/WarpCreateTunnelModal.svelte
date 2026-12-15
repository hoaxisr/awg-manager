<script lang="ts">
	import { untrack } from 'svelte';
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { Button, Dropdown, Modal, SegmentedControl, Toggle } from '$lib/components/ui';
	import type { DropdownOption, SegmentedOption } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import type {
		WarpAWGParams,
		WarpFilters,
		WarpHit,
		WarpLicenseWarning,
		WarpMasqueParams,
		WarpObfuscationSource,
		WarpProtocol,
		WarpRouteRef,
		WarpTargetMode,
		WarpTunnelRef,
		WarpUsqueInfo,
	} from '$lib/types/warpscout';
	import WarpIpv4Notice from './WarpIpv4Notice.svelte';
	import {
		awg3SummaryTag,
		countryFlag,
		masqueSummary,
		parseTunnelIpv4,
		sanitizeFilters,
		signatureProfileLabel,
		suggestFreeTunnelIpv4,
		warpErrorMessage,
	} from './warpscoutUi';

	interface Props {
		/** Узел, из которого создаётся туннель. Модалка монтируется на время диалога. */
		hit: WarpHit;
		/** Текущие фильтры сканера: протокол по умолчанию и фильтры профиля автопилота. */
		filters: WarpFilters;
		usque?: WarpUsqueInfo;
		/** Адрес IPv4 по умолчанию из учётной записи WARP. */
		accountAddressV4?: string;
		/** Известные туннели и занятые IPv4-адреса роутера для проверки конфликтов. */
		targets?: WarpTunnelRef[];
		usedIpv4?: string[];
		routes?: WarpRouteRef[];
		scanIface?: string;
		obfuscationSources?: WarpObfuscationSource[];
		globalAwg?: WarpAWGParams;
		/** В автопилоте есть несохранённые правки — включать его отсюда нельзя. */
		autopilotLocked: boolean;
		onclose: () => void;
		ondone: () => void | Promise<void>;
	}

	const licenseWarnReason: Record<WarpLicenseWarning, () => string> = {
		device_limit: m.warpscout_license_warn_device_limit,
		invalid_key: m.warpscout_license_warn_invalid_key,
		not_applied: m.warpscout_license_warn_not_applied,
		unverified: m.warpscout_license_warn_unverified,
		free_tier: m.warpscout_license_warn_free_tier,
		no_key: m.warpscout_license_warn_no_key,
	};

	let {
		hit,
		filters,
		usque,
		accountAddressV4 = '',
		targets = [],
		usedIpv4 = [],
		routes = [],
		scanIface = '',
		obfuscationSources = [],
		globalAwg,
		autopilotLocked,
		onclose,
		ondone,
	}: Props = $props();

	const isMasque = $derived(Boolean(hit.masque));
	const masqueParams = $derived<WarpMasqueParams | undefined>(hit.masque);

	const warpRoutes = $derived(
		routes.filter((r) => r.kind === 'warp' && !!r.tunnelId && !!r.tunnelMode),
	);
	const initialVia = untrack(() => {
		if (hit.masque) return '';
		const r = routes.find((x) => x.name === scanIface && x.kind === 'warp' && !!x.tunnelId && !!x.tunnelMode);
		return r ? `${r.tunnelMode}:${r.tunnelId}` : '';
	});
	const defaultMasqueName = untrack(() => `WARP MASQUE ${hit.colo || ''}`.trim());
	const defaultDirectName = untrack(() => `WARP ${hit.colo || ''}`.trim());
	const defaultCascadeName = untrack(() => `WARP-in-WARP ${hit.colo || ''}`.trim());

	let viaKey = $state(initialVia);
	const viaRoute = $derived(
		warpRoutes.find((r) => `${r.tunnelMode}:${r.tunnelId}` === viaKey),
	);

	const modeOptions = $derived<SegmentedOption<WarpTargetMode>[]>([
		{ value: 'kernel', label: 'Kernel AWG', disabled: !!viaRoute },
		{ value: 'native', label: 'Native WG' },
		{ value: 'system', label: m.warpscout_mode_system_short() },
	]);
	const protocolOptions = $derived<SegmentedOption<WarpProtocol>[]>([
		{ value: 'awg', label: 'AmneziaWG' },
		{ value: 'wg', label: 'WG' },
	]);
	const viaOptions = $derived<DropdownOption[]>([
		{ value: '', label: m.warpscout_modal_via_direct() },
		...warpRoutes.map((r) => ({
			value: `${r.tunnelMode}:${r.tunnelId}`,
			label: m.warpscout_modal_via_warp({ name: r.label || r.name, iface: r.name }),
		})),
	]);
	const effectiveAwg = $derived(hit.awg ?? globalAwg);
	const obfOptions = $derived<DropdownOption[]>([
		{
			value: '',
			label: (hit.awg ? m.warpscout_modal_obf_matched : m.warpscout_modal_obf_global)({
				label: `${signatureProfileLabel(effectiveAwg?.signatureProfile)} · Jc ${effectiveAwg?.jc ?? 0}${effectiveAwg?.generatedDomain ? ` · ${effectiveAwg.generatedDomain}` : ''}${awg3SummaryTag(effectiveAwg) ? ` · ${awg3SummaryTag(effectiveAwg)}` : ''}`,
			}),
		},
		...obfuscationSources.map((s) => {
			const tag = awg3SummaryTag(s.awg);
			return {
				value: `${s.mode}:${s.id}`,
				label: `${s.name}${s.iface ? ` (${s.iface})` : ''} · Jc ${s.awg.jc}${tag ? ` · ${tag}` : ''}`,
			};
		}),
	]);

	let name = $state(
		untrack(() =>
			hit.masque
				? defaultMasqueName
				: initialVia
					? defaultCascadeName
					: defaultDirectName,
		),
	);
	let nameEdited = $state(false);
	let addressEdited = $state(false);
	let addressV4 = $state(
		untrack(() =>
			hit.masque
				? suggestFreeTunnelIpv4(accountAddressV4 || '172.16.0.2', targets, usedIpv4)
				: initialVia
					? suggestFreeTunnelIpv4('172.16.0.3', targets, usedIpv4)
					: accountAddressV4 || '172.16.0.2',
		),
	);
	let mode = $state<WarpTargetMode>(
		untrack(() =>
			hit.masque ? 'masque' : initialVia ? 'native' : 'kernel',
		),
	);
	let protocol = $state<WarpProtocol>(
		untrack(() => (filters.protocol === 'masque' ? 'awg' : filters.protocol)),
	);
	let obfSourceKey = $state('');
	let autopilot = $state(false);
	let reuseAccount = $state(false);
	let defaultRoute = $state(true);
	let applying = $state(false);

	const selectedObf = $derived(
		obfuscationSources.find((s) => `${s.mode}:${s.id}` === obfSourceKey),
	);
	// Внешний туннель выбран, но из списка исчез (удалён или стал защищённым,
	// пока форма открыта): без него запрос ушёл бы как обычный прямой туннель
	// под именем и адресом каскада.
	const viaLost = $derived(!isMasque && viaKey !== '' && !viaRoute);
	const isCascadeKernel = $derived(!isMasque && !!viaRoute && mode === 'kernel');
	const isNativePlainWg = $derived(!isMasque && mode === 'native' && protocol === 'wg');
	const masqueOsUnsupported = $derived(isMasque && usque?.supportsTun === false);

	function onViaChange(next: string): void {
		viaKey = next;
		const isCascade = warpRoutes.some((r) => `${r.tunnelMode}:${r.tunnelId}` === next);
		if (isCascade && mode === 'kernel') mode = 'native';
		if (!nameEdited) {
			name = isCascade ? defaultCascadeName : defaultDirectName;
		}
		// Как и имя: введённый руками адрес не перезаписываем, а при возврате
		// к прямому туннелю возвращаем адрес учётной записи.
		if (!addressEdited) {
			addressV4 = isCascade
				? suggestFreeTunnelIpv4('172.16.0.3', targets, usedIpv4)
				: accountAddressV4 || '172.16.0.2';
		}
	}

	const parsedIp = $derived(parseTunnelIpv4(addressV4));
	const addrValid = $derived(parsedIp !== null);

	async function submit(): Promise<void> {
		if (!parsedIp || viaLost || isCascadeKernel || isNativePlainWg || masqueOsUnsupported) return;
		const enableAutopilot = autopilot && !autopilotLocked;
		applying = true;
		try {
			const res = await api.warpscoutApply({
				action: 'create',
				endpoint: hit.endpoint,
				colo: hit.colo || undefined,
				mode: isMasque ? 'masque' : mode,
				name: name.trim() || undefined,
				addressV4: parsedIp.normalized,
				protocol: isMasque ? 'masque' : protocol,
				viaMode: isMasque ? undefined : viaRoute?.tunnelMode,
				viaId: isMasque ? undefined : viaRoute?.tunnelId,
				awg: !isMasque && protocol === 'awg' ? (selectedObf ? selectedObf.awg : hit.awg) : undefined,
				masque: isMasque ? masqueParams : undefined,
				enableAutopilot,
				filters: enableAutopilot
					? sanitizeFilters({ ...filters, protocol: isMasque ? 'masque' : protocol })
					: undefined,
				reuseAccount: (!isMasque && reuseAccount) || undefined,
				defaultRoute: isMasque ? defaultRoute : undefined,
			});
			const created = res.tunnel?.name || res.tunnel?.id || name;
			notifications.success(
				res.accountReused
					? m.warpscout_created_reused_ok({ name: created })
					: enableAutopilot && res.profileId
						? m.warpscout_created_with_auto({ name: created })
						: m.warpscout_created_ok({ name: created }),
			);
			if (res.licenseWarning) {
				notifications.warning(
					m.warpscout_created_license_warn({ name: created, reason: licenseWarnReason[res.licenseWarning]() }),
				);
			}
			onclose();
			await ondone();
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		} finally {
			applying = false;
		}
	}
</script>

<Modal open title={m.warpscout_modal_create_title()} size="md" {onclose}>
	<div class="modal-body">
		<p class="note">
			{m.warpscout_modal_node()} <span class="mono">{hit.endpoint}</span>
			{#if hit.colo}· {hit.colo}{/if}
			{#if hit.loc}{countryFlag(hit.loc)} {hit.loc}{/if}
		</p>
		{#if isMasque}
			<p class="note">{m.warpscout_masque_create_note({ summary: masqueSummary(masqueParams) })}</p>
			{#if masqueOsUnsupported}
				<p class="note warn">{m.warpscout_masque_os5_required()}</p>
			{/if}
		{/if}
		<label class="stack">
			<span class="ws-label">{m.warpscout_field_name()}</span>
			<input
				class="field-input"
				type="text"
				bind:value={name}
				oninput={() => (nameEdited = true)}
				maxlength={64}
			/>
		</label>
		{#if !isMasque && viaLost}
			<p class="note warn">{m.warpscout_modal_via_lost()}</p>
		{/if}
		{#if !isMasque && warpRoutes.length > 0}
			<div class="stack">
				<Dropdown
					label={m.warpscout_modal_via_label()}
					value={viaKey}
					options={viaOptions}
					fullWidth
					onchange={onViaChange}
				/>
				{#if viaRoute}
					<p class="note">{m.warpscout_modal_via_hint({ name: viaRoute.label || viaRoute.name })}</p>
				{/if}
			</div>
		{/if}
		<label class="stack">
			<span class="ws-label">{m.warpscout_acct_ipv4()}</span>
			<input
				class="field-input mono"
				type="text"
				placeholder="172.16.0.2"
				bind:value={addressV4}
				oninput={() => (addressEdited = true)}
				maxlength={20}
			/>
			<WarpIpv4Notice
				value={addressV4}
				{targets}
				{usedIpv4}
				onsuggest={(ip) => {
					addressV4 = ip;
					addressEdited = true;
				}}
			/>
		</label>
		{#if !isMasque}
			<div class="stack">
				<span class="ws-label">{m.warpscout_field_tunnel_mode()}</span>
				<SegmentedControl
					value={mode}
					options={modeOptions}
					ariaLabel={m.warpscout_field_tunnel_mode()}
					onchange={(v) => (mode = v)}
				/>
				{#if isCascadeKernel}
					<p class="note warn">{m.warpscout_modal_via_kernel_warn()}</p>
				{/if}
			</div>
			<div class="stack">
				<span class="ws-label">{m.warpscout_field_protocol()}</span>
				<SegmentedControl
					value={protocol}
					options={protocolOptions}
					ariaLabel={m.warpscout_field_protocol()}
					onchange={(v) => (protocol = v)}
				/>
				{#if isNativePlainWg}
					<p class="note warn">{m.warpscout_modal_native_wg_warn()}</p>
				{/if}
			</div>
			{#if protocol === 'awg' && obfuscationSources.length > 0}
				<Dropdown
					label={m.warpscout_modal_obf_label()}
					value={obfSourceKey}
					options={obfOptions}
					fullWidth
					onchange={(v) => (obfSourceKey = v)}
				/>
			{:else if protocol === 'awg' && hit.awg}
				{@const awg3Tag = awg3SummaryTag(hit.awg)}
				<p class="note">
					{m.warpscout_create_obf_matched({
						profile: signatureProfileLabel(hit.awg.signatureProfile),
						jc: String(hit.awg.jc),
						jmin: String(hit.awg.jmin),
						jmax: String(hit.awg.jmax),
					})}{#if hit.awg.generatedDomain} · <span class="mono">{hit.awg.generatedDomain}</span>{/if}{#if awg3Tag} · {awg3Tag}{/if}
				</p>
			{/if}
		{/if}
		{#if isMasque}
			<Toggle
				checked={defaultRoute}
				size="sm"
				label={m.warpscout_masque_default_route_label()}
				hint={m.warpscout_masque_default_route_hint()}
				onchange={(v) => (defaultRoute = v)}
			/>
		{/if}
		<Toggle
			checked={autopilot && !autopilotLocked}
			size="sm"
			label={m.warpscout_enable_auto_create()}
			hint={autopilotLocked ? m.warpscout_autopilot_locked_hint() : ''}
			disabled={autopilotLocked}
			onchange={(v) => (autopilot = v)}
		/>
		{#if !isMasque}
			<Toggle
				checked={reuseAccount}
				size="sm"
				label={m.warpscout_reuse_acct_create()}
				hint={m.warpscout_reuse_acct_hint()}
				onchange={(v) => (reuseAccount = v)}
			/>
		{/if}
	</div>
	{#snippet actions()}
		<Button variant="ghost" onclick={onclose} disabled={applying}>
			{m.common_cancel()}
		</Button>
		<Button
			variant="primary"
			loading={applying}
			disabled={!addrValid || viaLost || isCascadeKernel || isNativePlainWg || masqueOsUnsupported}
			onclick={submit}
		>
			{m.common_create()}
		</Button>
	{/snippet}
</Modal>

<style>
	.modal-body {
		display: flex;
		flex-direction: column;
		gap: 0.8rem;
	}
	.stack {
		display: flex;
		flex-direction: column;
		gap: 0.3rem;
	}
	.ws-label {
		font-size: 0.75rem;
		font-weight: 500;
		color: var(--color-text-secondary);
	}
	.note {
		margin: 0;
		font-size: 0.76rem;
		color: var(--color-text-secondary);
		line-height: 1.4;
	}
	.note.warn {
		color: var(--color-warning);
	}
	.mono {
		font-family: var(--font-mono);
	}
</style>
