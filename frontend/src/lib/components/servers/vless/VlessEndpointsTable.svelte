<script lang="ts">
	// Таблица «Точки входа» VLESS: эндпоинты конфига и прямой Reality одной
	// таблицей. Переключатель и удаление строка делает сама; окно точки входа
	// открывает раздел (onedit: что открыть).
	import { m } from '$lib/i18n';
	import type { XrayConfig, XrayEndpointConfig, XHTTPTuning } from '$lib/types';
	import type { XrayRealityState } from '$lib/types/xray';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import { Button, ConfirmModal, RowMenuItem } from '$lib/components/ui';
	import TunnelTable from '$lib/components/tunnels/table/TunnelTable.svelte';
	import type { TunnelColumn, TunnelRowView } from '$lib/components/tunnels/table/types';
	import { getVlessPresetLabel } from '../external-access/connectionLabels';
	import { effectiveXHTTPDisplay, endpointSchemeLabel, getEndpointScheme, realityDestHost } from '../xrayEndpointModel';
	import { writeVlessEndpoints, type VlessEndpointTarget } from './vlessData';

	interface Props {
		config: XrayConfig;
		endpoints: XrayEndpointConfig[];
		tuning: XHTTPTuning | null;
		realityState: XrayRealityState | null;
		onadd: () => void;
		onedit: (target: VlessEndpointTarget) => void;
		/** Список изменился — раздел перечитывает данные. */
		onchanged: () => void;
	}

	let { config, endpoints, tuning, realityState, onadd, onedit, onchanged }: Props = $props();

	const REALITY = 'reality';

	const hasReality = $derived(Boolean(realityState?.settings?.public_key || realityState?.settings?.enabled));
	const realityOn = $derived(Boolean(realityState?.settings?.enabled));
	const uplink = $derived(tuning?.uplink_method || config.uplink_method || 'POST');

	const columns = $derived<TunnelColumn[]>([
		{ id: 'text', key: 'scheme', label: m.servers_vless_col_scheme() },
		{ id: 'text', key: 'address', label: m.servers_vless_col_address(), phone: true },
		{ id: 'text', key: 'transport', label: m.servers_vless_col_transport() },
	]);

	const nameOf = (ep: XrayEndpointConfig) => ep.name || ep.public_domain;

	function address(ep: XrayEndpointConfig): string {
		const base = `${ep.public_domain}:${ep.public_port || config.public_port || 443}${ep.path || config.path || '/cdn-bridge/'}`;
		return ep.connection_way === 'external_https' && ep.origin_host ? `${base} → ${ep.origin_host}` : base;
	}

	function transport(ep: XrayEndpointConfig): string {
		if (ep.mode === 'finiteproto' || ep.transport === 'finiteproto') {
			return m.servers_xray_fp_badge({
				kb: Math.round((ep.xhttp_tuning?.fp_chunk_bytes || 131072) / 1024),
				ways: ep.xhttp_tuning?.fp_max_ways || 1,
			});
		}
		const d = effectiveXHTTPDisplay(ep, tuning, uplink);
		return `XHTTP (${d.mode}) · ${getVlessPresetLabel(d.preset)} · ${d.uplinkMethod}`;
	}

	let toggling = $state(new Set<string>());

	const rows = $derived.by<TunnelRowView[]>(() => {
		const list: TunnelRowView[] = endpoints.map((ep) => ({
			key: ep.id,
			name: nameOf(ep),
			onopen: () => onedit({ kind: 'endpoint', endpoint: ep }),
			toggle: {
				checked: ep.enabled,
				busy: toggling.has(ep.id),
				disabled: toggling.has(ep.id),
				onchange: () => void toggleEndpoint(ep),
			},
			cells: {
				scheme: endpointSchemeLabel(getEndpointScheme(ep)),
				address: address(ep),
				transport: transport(ep),
			},
		}));
		const rs = realityState;
		if (hasReality && rs) {
			const s = rs.settings;
			const host = s.public_host || rs.network?.public_host || m.servers_xray_address_unknown();
			const conns = rs.runtime.running ? m.servers_xray_active_conns({ n: rs.runtime.active_conns }) : '';
			list.push({
				key: REALITY,
				name: m.servers_xray_reality_row_name(),
				onopen: () => onedit({ kind: 'reality' }),
				toggle: {
					checked: realityOn,
					busy: toggling.has(REALITY),
					disabled: toggling.has(REALITY),
					onchange: () => void toggleReality(),
				},
				cells: {
					scheme: endpointSchemeLabel('reality'),
					address: `${host}:${s.port} ${m.servers_xray_masquerade_as({ sni: s.server_names?.[0] || realityDestHost(s.dest) })}`,
					transport: [s.transport === 'xhttp' ? 'XHTTP (stream-one)' : 'TCP (raw)', conns].filter(Boolean).join(' '),
				},
			});
		}
		return list;
	});

	// Предупреждения Reality, которые раньше были бейджами у строки, — видимым текстом.
	const realityWarnings = $derived.by<string[]>(() => {
		const rs = realityState;
		if (!hasReality || !rs || !realityOn) return [];
		const out: string[] = [];
		if (rs.network?.white_ip === false) out.push(m.servers_xray_needs_white_ip());
		if (!config.enabled) out.push(m.servers_xray_server_off());
		else if (rs.last_error && !rs.runtime.running) out.push(m.servers_xray_start_error());
		else if (rs.runtime.running && !rs.wan_port_open) out.push(m.servers_xray_port_not_open({ port: rs.settings.port }));
		if (rs.last_error) out.push(rs.last_error);
		return out;
	});

	function setBusy(key: string, on: boolean): void {
		const next = new Set(toggling);
		if (on) next.add(key);
		else next.delete(key);
		toggling = next;
	}

	async function toggleEndpoint(ep: XrayEndpointConfig): Promise<void> {
		if (toggling.has(ep.id)) return;
		const next = !ep.enabled;
		if (!next && endpoints.filter((e) => e.enabled).length <= 1 && !realityOn) {
			notifications.error(m.servers_xray_route_keep_one());
			return;
		}
		setBusy(ep.id, true);
		try {
			await writeVlessEndpoints((list) => list.map((e) => (e.id === ep.id ? { ...e, enabled: next } : e)));
			notifications.success(next ? m.servers_xray_route_on({ name: nameOf(ep) }) : m.servers_xray_route_off({ name: nameOf(ep) }));
			onchanged();
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.servers_xray_route_toggle_failed());
		} finally {
			setBusy(ep.id, false);
		}
	}

	async function toggleReality(): Promise<void> {
		if (toggling.has(REALITY)) return;
		const next = !realityOn;
		if (!next && endpoints.filter((e) => e.enabled).length === 0) {
			notifications.error(m.servers_xray_route_keep_one());
			return;
		}
		setBusy(REALITY, true);
		try {
			await api.updateXrayReality({ enabled: next });
			notifications.success(next ? m.servers_xray_reality_route_on() : m.servers_xray_reality_route_off());
			onchanged();
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.servers_xray_reality_toggle_failed());
			onchanged();
		} finally {
			setBusy(REALITY, false);
		}
	}

	// Последнюю точку входа и последнюю включённую удалить нельзя: сервер
	// остался бы без рабочего адреса.
	function canDelete(key: string): boolean {
		const total = endpoints.length + (hasReality ? 1 : 0);
		const enabled = endpoints.filter((e) => e.enabled).length + (realityOn ? 1 : 0);
		const on = key === REALITY ? realityOn : Boolean(endpoints.find((e) => e.id === key)?.enabled);
		return total > 1 && !(on && enabled <= 1);
	}

	let confirmKey = $state<string | null>(null);
	let busy = $state(false);
	const confirmEp = $derived(confirmKey && confirmKey !== REALITY ? endpoints.find((e) => e.id === confirmKey) : undefined);

	async function remove(): Promise<void> {
		const key = confirmKey;
		if (!key || busy) return;
		busy = true;
		try {
			if (key === REALITY) {
				await api.updateXrayReality({ reset: true });
				notifications.success(m.servers_xray_reality_deleted());
			} else {
				const name = confirmEp ? nameOf(confirmEp) : key;
				await writeVlessEndpoints((list) => list.filter((e) => e.id !== key));
				notifications.success(m.servers_xray_route_deleted({ name }));
			}
			confirmKey = null;
			onchanged();
		} catch (e) {
			notifications.error(
				e instanceof Error
					? e.message
					: key === REALITY
						? m.servers_xray_reality_delete_failed()
						: m.servers_xray_route_delete_failed(),
			);
		} finally {
			busy = false;
		}
	}
</script>

<div class="kv-sub">
	<div class="kv-sub-head">
		<h3 class="kv-sub-title">{m.servers_vless_endpoints_title()}</h3>
		<div class="kv-sub-tools">
			<Button size="sm" onclick={onadd}>{m.servers_vless_endpoints_add()}</Button>
		</div>
	</div>
	<p class="kv-desc">{m.servers_vless_endpoints_desc()}</p>

	{#if rows.length === 0}
		<div class="kv-plate">{m.servers_vless_endpoints_empty()}</div>
	{:else}
		<TunnelTable ariaLabel={m.servers_vless_endpoints_title()} nameLabel={m.servers_vless_col_name()} {columns} {rows}>
			{#snippet menu(row, close)}
				<RowMenuItem {close} onclick={() => row.onopen?.()}>{m.common_edit()}</RowMenuItem>
				{#if canDelete(row.key)}
					<RowMenuItem {close} danger onclick={() => (confirmKey = row.key)}>{m.common_delete()}</RowMenuItem>
				{/if}
			{/snippet}
		</TunnelTable>
		{#if realityWarnings.length}
			<p class="field-callout-warn vless-warn">
				{m.servers_xray_reality_row_name()}: {realityWarnings.join(' · ')}
			</p>
		{/if}
	{/if}
</div>

{#if confirmKey}
	<ConfirmModal
		open
		title={m.servers_vless_endpoint_delete_title()}
		message={confirmKey === REALITY
			? m.servers_xray_reality_delete_confirm()
			: m.servers_xray_route_delete_confirm({ name: confirmEp ? nameOf(confirmEp) : confirmKey })}
		confirmLabel={m.common_delete()}
		variant="danger"
		{busy}
		onConfirm={remove}
		onClose={() => !busy && (confirmKey = null)}
	/>
{/if}

<style>
	.vless-warn {
		margin-top: 8px;
	}
</style>
