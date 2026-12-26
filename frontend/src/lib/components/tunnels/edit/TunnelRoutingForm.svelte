<!-- Вкладка «Маршрутизация» карточки туннеля: каждая правка сохраняется сразу. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { Route, Router } from 'lucide-svelte';
	import { api } from '$lib/api/client';
	import { SettingsSectionLabel } from '$lib/components/settings';
	import { Dropdown, Toggle, type DropdownOption } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { tunnels } from '$lib/stores/legacyTunnels';
	import type { AWGTunnel, RouterInterface, TunnelListItem, WANInterface } from '$lib/types';
	import { notifyFailure } from '$lib/utils/failure';
	import { ispCause, ispLabelToSave, withCurrentIsp } from '$lib/utils/ispChoice';
	import { m } from '$lib/i18n';

	interface Props {
		tunnel: AWGTunnel;
		allTunnels: TunnelListItem[];
		isOS5: boolean;
		locked: boolean;
	}

	let { tunnel = $bindable(), allTunnels, isOS5, locked }: Props = $props();

	let wanInterfaces = $state<WANInterface[]>([]);
	let allInterfaces = $state<RouterInterface[]>([]);
	let showAllInterfaces = $state(false);
	let loadingAllInterfaces = $state(false);
	let savingIsp = $state(false);
	let savingDefaultRoute = $state(false);

	const currentIsp = $derived({ value: tunnel.ispInterface || 'auto', label: tunnel.ispInterfaceLabel ?? '' });
	const otherTunnels = $derived(allTunnels.filter((t) => t.id !== tunnel.id));

	onMount(async () => {
		try {
			wanInterfaces = await api.getWANInterfaces();
		} catch (e) {
			notifyFailure((reason) => m.tunnel_detail_wan_load_failed({ reason }), e);
		}
	});

	const ispOpts = $derived<DropdownOption[]>([
		{ value: 'auto', label: m.tunnel_detail_isp_auto() },
		// Лежащий WAN помечаем: порт провайдера под PPPoE носит подпись
		// провайдера, но IPv4 на нём нет никогда (#1166).
		...wanInterfaces.map((iface) => ({
			value: iface.name,
			label: iface.state === 'up'
				? `${iface.label} (${iface.name})`
				: m.tunnel_detail_isp_down({ label: iface.label, name: iface.name }),
		})),
		...(showAllInterfaces
			? allInterfaces
				.filter((i) => !wanInterfaces.some((w) => w.name === i.name))
				.map((iface) => ({ value: iface.name, label: `${iface.label} (${iface.name})` }))
			: []),
		// На OS4 маршрутом до endpoint никто не управляет — выбор
		// «через туннель» ничего бы не сделал (F806).
		...(isOS5
			? otherTunnels.map((t) => ({ value: `tunnel:${t.id}`, label: t.name, group: m.tunnel_detail_isp_via_tunnel_group() }))
			: []),
	]);

	async function toggleDefaultRoute() {
		savingDefaultRoute = true;
		try {
			const data = await api.toggleDefaultRoute(tunnel.id);
			tunnel.defaultRoute = data.defaultRoute;
			// Tunnels list view shows the default-route chip — keep its
			// polling snapshot in sync with the single-tunnel view.
			tunnels.invalidate();
		} catch (e) {
			notifyFailure((reason) => m.tunnel_detail_default_route_failed({ name: tunnel.name, reason }), e);
		} finally {
			savingDefaultRoute = false;
		}
	}

	async function updateIspInterface(value: string) {
		savingIsp = true;
		try {
			const ispLabel = ispLabelToSave(value, currentIsp, allTunnels, [...wanInterfaces, ...allInterfaces]);
			const saved = await api.updateTunnel(tunnel.id, {
				ispInterface: value,
				ispInterfaceLabel: ispLabel,
			});
			if (saved.startError) notifications.warning(m.tunnel_detail_saved_not_started({ reason: saved.startError }));
			saved.warnings?.forEach((w) => notifications.warning(w));
			tunnel.ispInterface = value === 'auto' ? '' : value;
			tunnel.ispInterfaceLabel = ispLabel;
			tunnels.invalidate();
		} catch (e) {
			notifyFailure((reason) => m.tunnel_detail_isp_failed({ name: tunnel.name, reason }), ispCause(e));
		} finally {
			savingIsp = false;
		}
	}

	async function toggleAllInterfaces(checked: boolean) {
		showAllInterfaces = checked;
		if (checked && allInterfaces.length === 0) {
			loadingAllInterfaces = true;
			try {
				allInterfaces = await api.getAllInterfaces();
			} catch (e) {
				showAllInterfaces = false;
				notifyFailure((reason) => m.tunnel_detail_wan_load_failed({ reason }), e);
			} finally {
				loadingAllInterfaces = false;
			}
		}
	}
</script>

<div class="tab-form">
	<section class="card tunnel-section">
		<SettingsSectionLabel label={m.tunnel_detail_section_isp()} icon={Router} tone="orange" header />
		<p class="section-hint">{m.tunnel_detail_isp_hint()}</p>
		<Dropdown
			value={currentIsp.value}
			options={withCurrentIsp(ispOpts, currentIsp)}
			onchange={updateIspInterface}
			disabled={savingIsp || locked}
			fullWidth
		/>
		<div class="setting-row toggle-inline-row advanced-toggle">
			<div class="flex flex-col gap-1">
				<span class="font-medium">{m.tunnel_detail_show_all_ifaces()}</span>
				<span class="setting-description">{m.tunnel_detail_show_all_ifaces_desc()}</span>
			</div>
			<Toggle
				checked={showAllInterfaces}
				onchange={toggleAllInterfaces}
				loading={loadingAllInterfaces}
			/>
		</div>
	</section>

	<section class="card tunnel-section">
		<SettingsSectionLabel label={m.tunnel_detail_section_default_route()} icon={Route} tone="green" header />
		<div class="setting-row toggle-inline-row">
			<div class="flex flex-col gap-1">
				<span class="font-medium">NDMS Default Route</span>
				<span class="setting-description">
					{m.tunnel_detail_default_route_desc_1()} <br>
					{m.tunnel_detail_default_route_desc_2()} <br>
					{m.tunnel_detail_default_route_desc_3()}</span>
			</div>
			<Toggle checked={tunnel.defaultRoute} onchange={() => toggleDefaultRoute()} loading={savingDefaultRoute} disabled={locked} controlled />
		</div>
	</section>
</div>

<style>
	.tunnel-section {
		background: var(--color-settings-surface-bg);
	}

	.section-hint {
		color: var(--color-text-muted);
		font-size: 0.8125rem;
		margin: 0 0 12px 0;
	}

	.advanced-toggle {
		margin-top: var(--settings-gap);
		padding-top: var(--settings-gap);
		border-top: 1px solid var(--color-border);
	}
</style>
