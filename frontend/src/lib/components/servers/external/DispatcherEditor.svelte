<script lang="ts">
	// Окно «Домены внешнего доступа»: узлы диспетчера (вкл/выкл, правка,
	// удаление) и действие для неизвестных доменов. Правки копятся в черновике;
	// «Сохранить» кладёт изменённое поверх свежего чтения — PUT заменяет конфиг
	// целиком, и снимок с открытия окна откатил бы чужую правку.
	import { untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import { api } from '$lib/api/client';
	import { apiErrorCode } from '$lib/api/clientCore';
	import { notifications } from '$lib/stores/notifications';
	import { SaveError } from '$lib/components/layout';
	import { Button, Dropdown, EditorShell, RowMenuItem } from '$lib/components/ui';
	import TunnelTable from '$lib/components/tunnels/table/TunnelTable.svelte';
	import type { TunnelColumn, TunnelRowView } from '$lib/components/tunnels/table/types';
	import type { CDNDispatcherConfig, CDNRouteRule } from '$lib/types';
	import { EXTERNAL_ACCESS_LABELS } from '../external-access/connectionLabels';
	import { dispatcherPort } from './dispatcherModel';
	import DispatcherRouteEditor from './DispatcherRouteEditor.svelte';

	interface Props {
		config: CDNDispatcherConfig;
		onclose: () => void;
		onsaved: () => void;
	}

	let { config, onclose, onsaved }: Props = $props();

	const snapshot = (cfg: CDNDispatcherConfig) => ({
		routes: (cfg.routes ?? []).map((r) => ({ ...r })),
		// Той же давности, что и маршруты: по нему сервер переводит их цели на новый порт.
		tgTarget: cfg.tg_target,
		// Пустое на роутере значит 404 (так и показывает раздел).
		defaultAction: cfg.default_action === 'reject' ? ('reject' as const) : ('404' as const),
		xrayPathPrefix: cfg.xray_path_prefix || '/cdn-bridge',
	});
	let opened = $state.raw(untrack(() => snapshot(config)));
	let routes = $state<CDNRouteRule[]>(untrack(() => opened.routes.map((r) => ({ ...r }))));
	let defaultAction = $state(untrack(() => opened.defaultAction));

	const routesChanged = $derived(JSON.stringify(routes) !== JSON.stringify(opened.routes));
	const actionChanged = $derived(defaultAction !== opened.defaultAction);
	const dirty = $derived(routesChanged || actionChanged);

	/** Окно узла: route — правка, null — новый. */
	let routeTarget = $state<{ route: CDNRouteRule | null } | null>(null);
	let busy = $state(false);
	let saveError = $state.raw<unknown>(null);

	const columns = $derived<TunnelColumn[]>([
		{ id: 'text', key: 'description', label: m.servers_cdn_col_description() },
		{ id: 'text', key: 'services', label: m.servers_ext_dispatcher_col_services(), phone: true },
	]);

	const rows = $derived<TunnelRowView[]>(
		routes.map((r) => ({
			key: r.id,
			name: r.domain,
			onopen: () => (routeTarget = { route: r }),
			toggle: {
				checked: r.enabled,
				disabled: busy,
				title: r.enabled ? m.servers_cdn_route_disable() : m.servers_cdn_route_enable(),
				onchange: () => (routes = routes.map((x) => (x.id === r.id ? { ...x, enabled: !x.enabled } : x))),
			},
			cells: {
				description: r.description,
				services: [r.route_xray ? 'VLESS (XHTTP)' : '', r.route_telegram ? 'Telegram' : ''].filter(Boolean).join(' · '),
			},
		})),
	);

	function saveRoute(route: CDNRouteRule): void {
		routes = routes.some((r) => r.id === route.id)
			? routes.map((r) => (r.id === route.id ? route : r))
			: [...routes, route];
		routeTarget = null;
	}

	/** Маршруты сменили без нас: показать свежие вместо черновика, вернуть текст отказа. */
	async function reload(): Promise<unknown> {
		try {
			opened = snapshot(await api.getDispatcherConfig());
		} catch (e) {
			return e;
		}
		routes = opened.routes.map((r) => ({ ...r }));
		defaultAction = opened.defaultAction;
		onsaved();
		return new Error(m.servers_cdn_routes_changed());
	}

	async function save(): Promise<void> {
		if (busy) return;
		if (!dirty) {
			onclose();
			return;
		}
		busy = true;
		saveError = null;
		try {
			const fresh = await api.getDispatcherConfig();
			const updated = await api.updateDispatcherConfig({
				...fresh,
				// По маршрутам до правки сервер узнаёт, что их сменили без нас. Маршруты не
				// трогали — сверяем с только что прочитанными: их могли сменить и после чтения.
				expected_routes: fresh.routes ?? [],
				...(routesChanged ? { routes, tg_target: opened.tgTarget, expected_routes: opened.routes } : {}),
				...(actionChanged ? { default_action: defaultAction } : {}),
			});
			if (updated.warning) notifications.warning(updated.warning);
			else notifications.success(m.servers_cdn_saved());
			onsaved();
			onclose();
		} catch (e) {
			saveError = apiErrorCode(e) === 'ROUTES_CHANGED' ? await reload() : e;
		} finally {
			busy = false;
		}
	}
</script>

<EditorShell
	title={EXTERNAL_ACCESS_LABELS.dispatcherRailTitle}
	description={m.servers_cdn_subtitle()}
	{dirty}
	locked={busy || routeTarget !== null}
	{onclose}
>
	<div class="kv-sub-head">
		<h3 class="kv-sub-title">{m.servers_cdn_routes_title()}</h3>
		<div class="kv-sub-tools">
			<Button size="sm" disabled={busy} onclick={() => (routeTarget = { route: null })}>{m.servers_cdn_add_route()}</Button>
		</div>
	</div>
	{#if rows.length === 0}
		<div class="kv-plate">{m.servers_cdn_routes_empty()}</div>
	{:else}
		<TunnelTable ariaLabel={m.servers_cdn_routes_title()} nameLabel={m.servers_cdn_col_domain()} {columns} {rows}>
			{#snippet menu(row, close)}
				<RowMenuItem {close} onclick={() => row.onopen?.()}>{m.common_edit()}</RowMenuItem>
				<RowMenuItem {close} danger onclick={() => (routes = routes.filter((r) => r.id !== row.key))}>
					{m.common_delete()}
				</RowMenuItem>
			{/snippet}
		</TunnelTable>
	{/if}
	<SaveError error={saveError} />

	{#snippet aside()}
		<Dropdown
			label={m.servers_ext_dispatcher_default_action()}
			help={m.servers_cdn_default_action_hint()}
			options={[
				{ value: '404', label: m.servers_cdn_default_action_404() },
				{ value: 'reject', label: m.servers_cdn_default_action_reject() },
			]}
			disabled={busy}
			fullWidth
			value={defaultAction}
			onchange={(v) => (defaultAction = v === 'reject' ? 'reject' : '404')}
		/>
		<p class="kv-desc">
			<b>{m.servers_cdn_info_title({ port: dispatcherPort(config.listen_addr) })}</b>
			{m.servers_cdn_info_intro({ port: dispatcherPort(config.listen_addr) })}
			{m.servers_cdn_info_xray_before()} <b>VLESS (XHTTP)</b> {m.servers_cdn_info_xray_path()}
			<code>{opened.xrayPathPrefix}/*</code>, {m.servers_cdn_info_tg_before()} <b>{m.servers_cdn_tg_proxy()}</b> —
			{m.servers_cdn_info_tg_paths()} <code>/</code> {m.servers_cdn_info_and()} <code>/api/*</code>.
		</p>
	{/snippet}

	{#snippet actions(cancel)}
		<Button variant="primary" onclick={save} loading={busy}>{m.common_save()}</Button>
		<Button variant="ghost" disabled={busy} onclick={cancel}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>

{#if routeTarget}
	<DispatcherRouteEditor
		route={routeTarget.route}
		taken={routes.filter((r) => r.id !== routeTarget?.route?.id).map((r) => r.domain.toLowerCase())}
		xrayPathPrefix={opened.xrayPathPrefix}
		onclose={() => (routeTarget = null)}
		onsave={saveRoute}
	/>
{/if}
