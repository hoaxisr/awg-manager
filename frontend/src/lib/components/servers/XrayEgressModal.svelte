<script lang="ts">
	// Окно «Выход в интернет» VLESS: напрямую или через туннель, доступ в LAN.
	// Черновик — с момента открытия; «Сохранить» пишет только изменённое
	// (выход и LAN — отдельно) поверх свежего конфига.
	import { untrack } from 'svelte';
	import { m, uiText, type UiText } from '$lib/i18n';
	import { notifications } from '$lib/stores/notifications';
	import { Button, Dropdown, EditorShell, Input, RadioGroup, Toggle, type DropdownOption } from '$lib/components/ui';
	import type { XrayConfig } from '$lib/types';
	import type { EgressOption } from '$lib/types/serverWizard';
	import { EXTERNAL_ACCESS_LABELS, cleanTunnelDisplayName, unavailableSuffix } from './external-access/connectionLabels';
	import { writeVlessConfig } from './vless/vlessData';

	interface Props {
		config: XrayConfig;
		tunnelInterfaces: EgressOption[];
		hasLegacySocksEgress: boolean;
		currentEgressUnavailable: boolean;
		onclose: () => void;
		onsaved: () => void;
	}

	let { config, tunnelInterfaces, hasLegacySocksEgress, currentEgressUnavailable, onclose, onsaved }: Props = $props();

	type Mode = 'direct' | 'interface' | 'socks';
	interface Egress {
		mode: Mode;
		iface: string;
		socksPort: number;
		allowLan: boolean;
	}

	const CUSTOM = '__custom__';

	function fromConfig(c: XrayConfig): Egress {
		const raw = c.outbound_mode || (c.outbound_socks_port > 0 ? 'socks' : c.outbound_interface ? 'interface' : 'direct');
		const mode: Mode = raw === 'socks' ? 'socks' : raw === 'interface' || raw === 'outbound' ? 'interface' : 'direct';
		return {
			mode,
			iface: mode === 'interface' ? c.outbound_interface || '' : '',
			socksPort: mode === 'socks' ? (c.outbound_socks_port > 0 ? c.outbound_socks_port : 1099) : 0,
			allowLan: Boolean(c.allow_lan),
		};
	}

	const saved = untrack(() => fromConfig(config));
	const savedIface = saved.iface;
	let draft = $state<Egress>({ ...saved });
	let custom = $state(untrack(() => Boolean(saved.iface) && !tunnelInterfaces.some((t) => t.iface === saved.iface)));

	const egressChanged = $derived(
		draft.mode !== saved.mode || draft.iface.trim() !== saved.iface || draft.socksPort !== saved.socksPort,
	);
	const lanChanged = $derived(draft.allowLan !== saved.allowLan);
	const dirty = $derived(egressChanged || lanChanged);

	const modeOptions = $derived([
		{ value: 'direct' as Mode, label: EXTERNAL_ACCESS_LABELS.egressDirect },
		{ value: 'interface' as Mode, label: EXTERNAL_ACCESS_LABELS.egressTunnel },
	]);

	// Недоступный туннель остаётся в списке — с причиной под названием.
	const tunnelOptions = $derived<DropdownOption[]>([
		...tunnelInterfaces.map((t) => ({
			value: t.iface || t.id,
			label: `${cleanTunnelDisplayName(t.name)}${t.available ? '' : unavailableSuffix()}`,
			description: t.available
				? t.degraded_msg
				: t.unavailable_reason || t.degraded_msg || m.servers_ext_wiz_s4_opt_unavailable(),
		})),
		{ value: CUSTOM, label: m.servers_xray_egress_custom_iface() },
	]);

	function selectMode(mode: Mode): void {
		draft.mode = mode;
		if (mode === 'interface' && !draft.iface && tunnelInterfaces.length > 0) {
			draft.iface = tunnelInterfaces[0].iface || '';
			custom = false;
		}
		if (mode !== 'socks') draft.socksPort = 0;
	}

	let busy = $state(false);
	let saveError = $state<UiText>('');
	let ifaceError = $state<UiText>('');

	async function save(): Promise<void> {
		if (busy) return;
		saveError = ifaceError = '';
		if (!dirty) {
			onclose();
			return;
		}
		if (draft.mode === 'interface' && !draft.iface.trim()) {
			ifaceError = () => m.servers_xray_egress_pick_tunnel();
			return;
		}
		const patch: Partial<XrayConfig> = {};
		if (egressChanged) {
			patch.outbound_mode = draft.mode;
			patch.outbound_interface = draft.mode === 'interface' ? draft.iface.trim() : '';
			patch.outbound_socks_port = draft.mode === 'socks' ? draft.socksPort || 1099 : 0;
		}
		if (lanChanged) patch.allow_lan = draft.allowLan;
		busy = true;
		try {
			await writeVlessConfig(patch);
			notifications.success(m.servers_xray_egress_saved());
			onsaved();
			onclose();
		} catch (e) {
			const error = e instanceof Error ? e.message : m.servers_xray_egress_save_failed();
			saveError = () => m.servers_vless_save_failed({ error });
		} finally {
			busy = false;
		}
	}
</script>

<EditorShell title={m.servers_xray_egress_title()} description={m.servers_xray_egress_intro()} {dirty} locked={busy} {onclose}>
	{#if hasLegacySocksEgress && draft.mode === 'socks'}
		<p class="field-callout-warn">
			{EXTERNAL_ACCESS_LABELS.egressLegacyWarning}. {m.servers_xray_egress_legacy_desc()}
		</p>
	{/if}

	<RadioGroup
		label={m.servers_vless_egress_mode()}
		help={`${EXTERNAL_ACCESS_LABELS.egressDirect} — ${m.servers_xray_egress_direct_desc()}. ${EXTERNAL_ACCESS_LABELS.egressTunnel} — ${m.servers_xray_egress_tunnel_desc()}.`}
		name="vless-egress-mode"
		value={draft.mode}
		options={modeOptions}
		onchange={selectMode}
	/>

	{#if draft.mode === 'interface'}
		<Dropdown
			label={m.servers_vless_egress_tunnel()}
			placeholder={m.servers_xray_egress_pick_tunnel_placeholder()}
			value={custom ? CUSTOM : draft.iface}
			options={tunnelOptions}
			error={custom || tunnelInterfaces.length === 0 ? undefined : uiText(ifaceError) || undefined}
			fullWidth
			onchange={(v) => {
				if (v === CUSTOM) {
					custom = true;
				} else {
					custom = false;
					draft.iface = v;
				}
			}}
		/>
		{#if currentEgressUnavailable && draft.iface === savedIface}
			<p class="field-callout-warn">{m.servers_xray_egress_current_unavailable()}</p>
		{/if}
		{#if custom || tunnelInterfaces.length === 0}
			<Input
				label={m.servers_vless_egress_iface()}
				id="vless-egress-iface"
				placeholder={m.servers_xray_egress_iface_placeholder()}
				spellcheck={false}
				autocomplete="off"
				error={uiText(ifaceError) || undefined}
				fullWidth
				bind:value={draft.iface}
			/>
		{/if}
	{/if}

	<Toggle
		label={m.servers_xray_lan_title()}
		help={m.servers_xray_lan_desc()}
		checked={draft.allowLan}
		onchange={(v) => (draft.allowLan = v)}
	/>

	{#if saveError}
		<p class="field-callout-warn" role="alert">{uiText(saveError)}</p>
	{/if}

	{#snippet actions(cancel)}
		<Button variant="primary" onclick={save} loading={busy}>{m.common_save()}</Button>
		<Button variant="ghost" disabled={busy} onclick={cancel}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>
