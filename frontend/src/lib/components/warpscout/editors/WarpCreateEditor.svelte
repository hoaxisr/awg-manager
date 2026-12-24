<script lang="ts">
	import { untrack } from 'svelte';
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { Button, Dropdown, Input, RadioGroup, Toggle, EditorShell } from '$lib/components/ui';
	import type { DropdownOption } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { systemInfo } from '$lib/stores/system';
	import type { WarpHit, WarpLicenseWarning, WarpProtocol, WarpTargetMode } from '$lib/types/warpscout';
	import { backendUnavailable } from '$lib/utils/backendAvailability';
	import { notifyActionFailure } from '$lib/utils/failure';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import WarpIpv4Notice from '../WarpIpv4Notice.svelte';
	import WarpWatchToggle from '../WarpWatchToggle.svelte';
	import {
		awg3SummaryTag,
		countryFlag,
		modeLabel,
		parseTunnelIpv4,
		sanitizeFilters,
		signatureProfileLabel,
		suggestFreeTunnelIpv4,
		warpCause,
	} from '../warpscoutUi';

	interface Props {
		st: FreeVpnState;
		/** Узел, из которого создаётся туннель. Окно монтируется на время правки. */
		hit: WarpHit;
		/** Туннель создан: владелец перечитывает состояние и туннели. */
		ondone: () => Promise<void>;
		onclose: () => void;
	}

	const licenseWarnReason: Record<WarpLicenseWarning, () => string> = {
		device_limit: m.warpscout_license_warn_device_limit,
		invalid_key: m.warpscout_license_warn_invalid_key,
		not_applied: m.warpscout_license_warn_not_applied,
		unverified: m.warpscout_license_warn_unverified,
		free_tier: m.warpscout_license_warn_free_tier,
		no_key: m.warpscout_license_warn_no_key,
	};

	let { st, hit, ondone, onclose }: Props = $props();

	// Фильтры поиска: протокол по умолчанию и фильтры профиля автопилота.
	const filters = $derived(st.scanFilters);
	const accountAddressV4 = $derived(st.ws?.account?.addressV4 ?? '');
	const targets = $derived(st.targets);
	const usedIpv4 = $derived(st.ws?.usedIpv4 ?? []);
	const routes = $derived(st.ws?.routes ?? []);
	const scanIface = $derived((st.ws?.config.scanInterface ?? '').trim());
	const obfuscationSources = $derived(st.ws?.obfuscationSources ?? []);
	// Сохранённая обфускация, не черновик окна обфускации.
	const globalAwg = $derived(st.ws?.config.awg);

	const warpRoutes = $derived(
		routes.filter((r) => r.kind === 'warp' && !!r.tunnelId && !!r.tunnelMode),
	);
	const initialVia = untrack(() => {
		const r = routes.find((x) => x.name === scanIface && x.kind === 'warp' && !!x.tunnelId && !!x.tunnelMode);
		return r ? `${r.tunnelMode}:${r.tunnelId}` : '';
	});
	const defaultDirectName = untrack(() => `WARP ${hit.colo || ''}`.trim());
	const defaultCascadeName = untrack(() => `WARP-in-WARP ${hit.colo || ''}`.trim());

	let viaKey = $state(initialVia);
	const viaRoute = $derived(
		warpRoutes.find((r) => `${r.tunnelMode}:${r.tunnelId}` === viaKey),
	);

	const kernelOff = $derived(backendUnavailable('kernel', $systemInfo.data));
	const nativeOff = $derived(backendUnavailable('nativewg', $systemInfo.data));
	const modeOptions = $derived<{ value: WarpTargetMode; label: string; disabled?: boolean }[]>([
		{ value: 'kernel', label: modeLabel('kernel'), disabled: !!viaRoute || !!kernelOff },
		{ value: 'native', label: modeLabel('native'), disabled: !!nativeOff },
		{ value: 'system', label: m.warpscout_mode_system_short() },
	]);
	const protocolOptions: { value: WarpProtocol; label: string }[] = [
		{ value: 'awg', label: 'AmneziaWG' },
		{ value: 'wg', label: 'WG' },
	];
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

	const initialName = initialVia ? defaultCascadeName : defaultDirectName;
	let name = $state(initialName);
	let nameEdited = $state(false);
	let addressEdited = $state(false);
	const initialAddress = untrack(() =>
		initialVia ? suggestFreeTunnelIpv4('172.16.0.3', targets, usedIpv4) : accountAddressV4 || '172.16.0.2',
	);
	let addressV4 = $state(initialAddress);
	/** Вид, выбранный руками; null — решает панель, в том числе когда сведения о системе пришли позже окна. */
	let pickedMode = $state<WarpTargetMode | null>(null);
	const autoMode = $derived<WarpTargetMode>(viaKey || kernelOff ? 'native' : 'kernel');
	const mode = $derived(pickedMode ?? autoMode);
	const modeOff = $derived(mode === 'kernel' ? kernelOff : mode === 'native' ? nativeOff : '');
	const initialProtocol = untrack(() => filters.protocol);
	let protocol = $state<WarpProtocol>(initialProtocol);
	let obfSourceKey = $state('');
	let autopilot = $state(true);
	let reuseAccount = $state(false);
	let applying = $state(false);

	const dirty = $derived(
		name !== initialName ||
			addressV4 !== initialAddress ||
			viaKey !== initialVia ||
			(pickedMode !== null && pickedMode !== autoMode) ||
			protocol !== initialProtocol ||
			obfSourceKey !== '' ||
			!autopilot ||
			reuseAccount,
	);

	const selectedObf = $derived(
		obfuscationSources.find((s) => `${s.mode}:${s.id}` === obfSourceKey),
	);
	// Внешний туннель выбран, но из списка исчез (удалён или стал защищённым,
	// пока форма открыта): без него запрос ушёл бы как обычный прямой туннель
	// под именем и адресом каскада.
	const viaLost = $derived(viaKey !== '' && !viaRoute);
	const isCascadeKernel = $derived(!!viaRoute && mode === 'kernel');
	const isNativePlainWg = $derived(mode === 'native' && protocol === 'wg');

	function onViaChange(next: string): void {
		viaKey = next;
		const isCascade = warpRoutes.some((r) => `${r.tunnelMode}:${r.tunnelId}` === next);
		if (isCascade && pickedMode === 'kernel') pickedMode = null;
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
		if (!parsedIp || viaLost || isCascadeKernel || modeOff || isNativePlainWg) return;
		applying = true;
		try {
			const res = await api.warpscoutApply({
				action: 'create',
				endpoint: hit.endpoint,
				colo: hit.colo || undefined,
				mode,
				name: name.trim() || undefined,
				addressV4: parsedIp.normalized,
				protocol,
				viaMode: viaRoute?.tunnelMode,
				viaId: viaRoute?.tunnelId,
				awg: protocol === 'awg' ? (selectedObf ? selectedObf.awg : hit.awg) : undefined,
				enableAutopilot: autopilot,
				filters: autopilot ? sanitizeFilters({ ...filters, protocol }) : undefined,
				reuseAccount: reuseAccount || undefined,
			});
			const created = res.tunnel?.name || res.tunnel?.id || name;
			if (res.tunnel?.startError) {
				notifications.warning(m.warpscout_created_not_started({ name: created, reason: res.tunnel.startError }));
			} else {
				notifications.success(
					res.accountReused
						? m.warpscout_created_reused_ok({ name: created })
						: autopilot && res.profileId
							? m.warpscout_created_with_auto({ name: created })
							: m.warpscout_created_ok({ name: created }),
				);
			}
			if (res.licenseWarning) {
				notifications.warning(
					m.warpscout_created_license_warn({ name: created, reason: licenseWarnReason[res.licenseWarning]() }),
				);
			}
			if (autopilot && !res.profileId) notifications.warning(m.freevpn_watch_not_enabled({ name: created }));
			onclose();
			await ondone();
		} catch (e) {
			notifyActionFailure(m.freevpn_fail_create(), warpCause(e));
		} finally {
			applying = false;
		}
	}
</script>

<EditorShell
	title={m.warpscout_modal_create_title()}
	description={m.freevpn_drawer_desc_create()}
	{dirty}
	locked={applying}
	{onclose}
>
	<h4 class="editor-group-title">{m.warpscout_modal_node()}</h4>
	<div class="node-rows">
		<div class="kv-row">
			<span class="kv-label">{m.freevpn_node_row_endpoint()}</span>
			<span class="kv-value kv-mono">{hit.endpoint}</span>
		</div>
		{#if hit.colo || hit.loc}
			<div class="kv-row">
				<span class="kv-label">{m.warpscout_col_location()}</span>
				<span class="kv-value">
					{#if hit.colo}<span class="kv-mono">{hit.colo}</span>{/if}
					{#if hit.loc}<span>{countryFlag(hit.loc)} {hit.loc}</span>{/if}
				</span>
			</div>
		{/if}
		{#if hit.pingMs > 0}
			<div class="kv-row">
				<span class="kv-label">{m.freevpn_col_ping()}</span>
				<span class="kv-value">{m.warpscout_ms({ ms: hit.pingMs })}</span>
			</div>
		{/if}
	</div>
	<Input
		label={m.warpscout_field_name()}
		id="warp-create-name"
		type="text"
		autocomplete="off"
		fullWidth
		maxlength={64}
		bind:value={name}
		oninput={() => (nameEdited = true)}
	/>
	<WarpWatchToggle {st} checked={autopilot} cascade={!!viaRoute} onchange={(v) => (autopilot = v)} />

	<details class="kv-more">
		<summary>{m.tunnel_edit_advanced()}</summary>
		<div class="more-fields">
			{#if warpRoutes.length > 0}
				<Dropdown
					label={m.warpscout_modal_via_label()}
					help={viaRoute ? m.warpscout_modal_via_hint({ name: viaRoute.label || viaRoute.name }) : undefined}
					value={viaKey}
					options={viaOptions}
					fullWidth
					onchange={onViaChange}
				/>
			{/if}
			<Input
				label={m.warpscout_acct_ipv4()}
				id="warp-create-ipv4"
				type="text"
				placeholder="172.16.0.2"
				autocomplete="off"
				fullWidth
				maxlength={20}
				bind:value={addressV4}
				oninput={() => (addressEdited = true)}
			/>
			<div class="stack">
				<RadioGroup
					label={m.warpscout_field_tunnel_mode()}
					name="warp-create-mode"
					value={mode}
					options={modeOptions}
					onchange={(v) => (pickedMode = v)}
				/>
				{#if kernelOff}
					<p class="kv-muted">{m.tunnel_edit_kind_unavailable({ name: modeLabel('kernel'), reason: kernelOff })}</p>
				{/if}
				{#if nativeOff}
					<p class="kv-muted">{m.tunnel_edit_kind_unavailable({ name: modeLabel('native'), reason: nativeOff })}</p>
				{/if}
			</div>
			<RadioGroup
				label={m.warpscout_field_protocol()}
				name="warp-create-protocol"
				value={protocol}
				options={protocolOptions}
				onchange={(v) => (protocol = v)}
			/>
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
				<p class="kv-muted">
					{m.warpscout_create_obf_matched({
						profile: signatureProfileLabel(hit.awg.signatureProfile),
						jc: String(hit.awg.jc),
						jmin: String(hit.awg.jmin),
						jmax: String(hit.awg.jmax),
					})}{#if hit.awg.generatedDomain} · <span class="kv-mono">{hit.awg.generatedDomain}</span>{/if}{#if awg3Tag} · {awg3Tag}{/if}
				</p>
			{/if}
			<div class="stack">
				<Toggle
					checked={reuseAccount}
					size="sm"
					spinner="none"
					label={m.warpscout_reuse_acct_create()}
					help={m.warpscout_reuse_acct_hint()}
					onchange={(v) => (reuseAccount = v)}
				/>
				{#if reuseAccount}
					<p class="field-callout-warn">{m.freevpn_reuse_acct_warn()}</p>
				{/if}
			</div>
		</div>
	</details>

	<!-- Что мешает создать — вне «Дополнительно»: под закрытым раскрытием причину не увидеть. -->
	<WarpIpv4Notice
		value={addressV4}
		{targets}
		{usedIpv4}
		onsuggest={(ip) => {
			addressV4 = ip;
			addressEdited = true;
		}}
	/>
	{#if viaLost}
		<p class="field-callout-warn">{m.warpscout_modal_via_lost()}</p>
	{:else if isCascadeKernel}
		<p class="field-callout-warn">{m.warpscout_modal_via_kernel_warn()}</p>
	{:else if modeOff}
		<p class="field-callout-warn">{m.tunnel_edit_kind_unavailable({ name: modeLabel(mode), reason: modeOff })}</p>
	{/if}
	{#if isNativePlainWg}
		<p class="field-callout-warn">{m.warpscout_modal_native_wg_warn()}</p>
	{/if}
	{#snippet actions(cancel)}
		<Button
			variant="primary"
			loading={applying}
			disabled={!addrValid || viaLost || isCascadeKernel || !!modeOff || isNativePlainWg}
			onclick={submit}
		>
			{m.common_create()}
		</Button>
		<Button variant="ghost" onclick={cancel} disabled={applying}>
			{m.common_cancel()}
		</Button>
	{/snippet}
</EditorShell>

<style>
	.node-rows {
		display: flex;
		flex-direction: column;
	}
	.editor-group-title + .node-rows {
		margin-top: -10px;
	}
	.more-fields {
		display: flex;
		flex-direction: column;
		gap: 18px;
	}
	/* Поля окна уже разделены отступом. */
	.kv-more {
		margin-top: 0;
	}
	.stack {
		display: flex;
		flex-direction: column;
		gap: 6px;
	}
</style>
