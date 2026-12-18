<script lang="ts">
	import { untrack } from 'svelte';
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { Button, Dropdown, Input, Toggle } from '$lib/components/ui';
	import type { DropdownOption } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import type { WarpHit, WarpLicenseWarning, WarpProtocol, WarpTargetMode } from '$lib/types/warpscout';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import WarpIpv4Notice from '../WarpIpv4Notice.svelte';
	import WarpRadios from '../WarpRadios.svelte';
	import {
		awg3SummaryTag,
		countryFlag,
		parseTunnelIpv4,
		sanitizeFilters,
		signatureProfileLabel,
		suggestFreeTunnelIpv4,
		warpErrorMessage,
	} from '../warpscoutUi';
	import WarpDrawerShell from './WarpDrawerShell.svelte';

	interface Props {
		st: FreeVpnState;
		/** Узел, из которого создаётся туннель. Окно монтируется на время правки. */
		hit: WarpHit;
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

	let { st, hit, onclose }: Props = $props();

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

	const modeOptions = $derived<{ value: WarpTargetMode; label: string; disabled?: boolean }[]>([
		{ value: 'kernel', label: 'Kernel AWG', disabled: !!viaRoute },
		{ value: 'native', label: 'Native WG' },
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
	const initialMode: WarpTargetMode = initialVia ? 'native' : 'kernel';
	let mode = $state<WarpTargetMode>(initialMode);
	const initialProtocol = untrack(() => filters.protocol);
	let protocol = $state<WarpProtocol>(initialProtocol);
	let obfSourceKey = $state('');
	let autopilot = $state(false);
	let reuseAccount = $state(false);
	let applying = $state(false);

	const dirty = $derived(
		name !== initialName ||
			addressV4 !== initialAddress ||
			viaKey !== initialVia ||
			mode !== initialMode ||
			protocol !== initialProtocol ||
			obfSourceKey !== '' ||
			autopilot ||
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
		if (!parsedIp || viaLost || isCascadeKernel || isNativePlainWg) return;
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
			notifications.success(
				res.accountReused
					? m.warpscout_created_reused_ok({ name: created })
					: autopilot && res.profileId
						? m.warpscout_created_with_auto({ name: created })
						: m.warpscout_created_ok({ name: created }),
			);
			if (res.licenseWarning) {
				notifications.warning(
					m.warpscout_created_license_warn({ name: created, reason: licenseWarnReason[res.licenseWarning]() }),
				);
			}
			onclose();
			await Promise.all([st.reload(), st.reloadTargets()]);
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		} finally {
			applying = false;
		}
	}
</script>

<WarpDrawerShell title={m.warpscout_modal_create_title()} {dirty} locked={applying} {onclose}>
	<div class="drawer-form">
		<p class="kv-desc">
			{m.warpscout_modal_node()} <span class="kv-mono">{hit.endpoint}</span>
			{#if hit.colo}· {hit.colo}{/if}
			{#if hit.loc}{countryFlag(hit.loc)} {hit.loc}{/if}
		</p>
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
		{#if viaLost}
			<p class="field-callout-warn">{m.warpscout_modal_via_lost()}</p>
		{/if}
		{#if warpRoutes.length > 0}
			<div class="stack">
				<Dropdown
					label={m.warpscout_modal_via_label()}
					value={viaKey}
					options={viaOptions}
					fullWidth
					onchange={onViaChange}
				/>
				{#if viaRoute}
					<p class="kv-muted">{m.warpscout_modal_via_hint({ name: viaRoute.label || viaRoute.name })}</p>
				{/if}
			</div>
		{/if}
		<div class="stack">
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
			<WarpIpv4Notice
				value={addressV4}
				{targets}
				{usedIpv4}
				onsuggest={(ip) => {
					addressV4 = ip;
					addressEdited = true;
				}}
			/>
		</div>
		<div class="stack">
			<WarpRadios
				label={m.warpscout_field_tunnel_mode()}
				name="warp-create-mode"
				value={mode}
				options={modeOptions}
				onchange={(v) => (mode = v)}
			/>
			{#if isCascadeKernel}
				<p class="field-callout-warn">{m.warpscout_modal_via_kernel_warn()}</p>
			{/if}
		</div>
		<div class="stack">
			<WarpRadios
				label={m.warpscout_field_protocol()}
				name="warp-create-protocol"
				value={protocol}
				options={protocolOptions}
				onchange={(v) => (protocol = v)}
			/>
			{#if isNativePlainWg}
				<p class="field-callout-warn">{m.warpscout_modal_native_wg_warn()}</p>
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
			<p class="kv-muted">
				{m.warpscout_create_obf_matched({
					profile: signatureProfileLabel(hit.awg.signatureProfile),
					jc: String(hit.awg.jc),
					jmin: String(hit.awg.jmin),
					jmax: String(hit.awg.jmax),
				})}{#if hit.awg.generatedDomain} · <span class="kv-mono">{hit.awg.generatedDomain}</span>{/if}{#if awg3Tag} · {awg3Tag}{/if}
			</p>
		{/if}
		<Toggle
			checked={autopilot}
			size="sm"
			label={m.warpscout_enable_auto_create()}
			onchange={(v) => (autopilot = v)}
		/>
		<Toggle
			checked={reuseAccount}
			size="sm"
			label={m.warpscout_reuse_acct_create()}
			hint={m.warpscout_reuse_acct_hint()}
			onchange={(v) => (reuseAccount = v)}
		/>
	</div>
	{#snippet actions(cancel)}
		<Button variant="ghost" onclick={cancel} disabled={applying}>
			{m.common_cancel()}
		</Button>
		<Button
			variant="primary"
			loading={applying}
			disabled={!addrValid || viaLost || isCascadeKernel || isNativePlainWg}
			onclick={submit}
		>
			{m.common_create()}
		</Button>
	{/snippet}
</WarpDrawerShell>

<style>
	.drawer-form {
		display: flex;
		flex-direction: column;
		gap: 0.8rem;
	}
	.drawer-form .kv-desc {
		margin: 0;
	}
	.stack {
		display: flex;
		flex-direction: column;
		gap: 0.3rem;
	}
</style>
