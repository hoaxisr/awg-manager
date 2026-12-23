<script lang="ts">
    import { m } from '$lib/i18n';
    import { api } from '$lib/api/client';
    import { errorMessage } from '$lib/utils/errorMessage';
    import type { StaticRouteList, RoutingTunnel } from '$lib/types';
    import { ConfirmModal, StoreStatusBadge, Button, Dropdown, type DropdownOption } from '$lib/components/ui';
    import { IpRouteCard, IpRouteEditModal, IpRouteImportModal } from '$lib/components/routing';
    import { IconPickerModal } from '$lib/components/dnsroutes';
    import { exportStaticRoutes, type PortableStaticRoute } from '$lib/utils/staticroute-export';
    import { downloadJson } from '$lib/utils/dns-export';
    import { notifications } from '$lib/stores/notifications';
    import { staticRoutesStore } from '$lib/stores/routing';
    import RoutingTabBodySkeleton from './RoutingTabBodySkeleton.svelte';
    import RoutingRuleAddMenu from '$lib/components/routing/RoutingRuleAddMenu.svelte';
    import { routingTunnelLabel } from '$lib/utils/routingTunnelOptions';

    interface Props {
        ipRoutes: StaticRouteList[];
        routingTunnels: RoutingTunnel[];
        editRuleId?: string;
        editRuleCounter?: number;
        bodyLoading?: boolean;
    }

    let { ipRoutes, routingTunnels, editRuleId = '', editRuleCounter = 0, bodyLoading = false }: Props = $props();

    // Open edit modal when search result is clicked.
    // Capture counter at mount to skip stale values on tab re-mount.
    // The handled request is remembered: a later refresh of the list (SSE)
    // must not reopen a modal the user has already closed.
    // svelte-ignore state_referenced_locally
    let handledEditCounter = editRuleCounter;
    $effect(() => {
        if (editRuleCounter > handledEditCounter && editRuleId) {
            const route = ipRoutes.find(r => r.id === editRuleId);
            if (route) {
                handledEditCounter = editRuleCounter;
                editingIpRoute = route;
                ipCreateOpen = true;
            }
        }
    });

    let editingIpRoute = $state<StaticRouteList | null>(null);
    let ipSelectionMode = $state(false);
    let ipSelected = $state<Set<string>>(new Set());
    let ipTunnelMode = $state(false);
    let ipBulkTunnelId = $state('');
    let ipBulkLoading = $state(false);
    let ipBulkDeleteConfirm = $state(false);
    let ipImportOpen = $state(false);
    let ipDeleteId = $state<string | null>(null);
    let ipToggling = $state<string[]>([]);
    let ipSaving = $state(false);
    let ipCreateOpen = $state(false);
    let iconPickerOpen = $state(false);
    let pickingForRoute = $state<StaticRouteList | null>(null);

    // Orphan = list whose tunnel was deleted (TunnelID=""). Kept in storage
    // so the user can reassign it via the Edit dialog instead of rebuilding
    // the CIDRs from scratch.
    // By name, as the other routing tabs list their rules (#851).
    let sortedIpRoutes = $derived([...ipRoutes].sort((a, b) => a.name.localeCompare(b.name)));
    let orphanRoutes = $derived(sortedIpRoutes.filter(r => !r.tunnelID));
    let boundRoutes = $derived(sortedIpRoutes.filter(r => r.tunnelID));
    let ipActiveCount = $derived(boundRoutes.filter(r => r.enabled).length);

    async function saveIpRoute(data: { name: string; tunnelID: string; subnets: string[]; fallback: '' | 'reject'; iconUrl?: string }) {
        ipSaving = true;
        try {
            if (editingIpRoute) {
                await api.updateStaticRoute({
                    ...editingIpRoute,
                    name: data.name,
                    tunnelID: data.tunnelID,
                    subnets: data.subnets,
                    fallback: data.fallback,
                    iconUrl: data.iconUrl,
                });
                notifications.success(m.routing_ip_updated());
            } else {
                await api.createStaticRoute({
                    name: data.name,
                    tunnelID: data.tunnelID,
                    subnets: data.subnets,
                    fallback: data.fallback,
                    iconUrl: data.iconUrl,
                    enabled: true,
                });
                notifications.success(m.routing_ip_created());
            }

            ipCreateOpen = false;
            editingIpRoute = null;
        } catch (e) {
            notifications.error(errorMessage(e, m.routing_error_save()));
        } finally {
            ipSaving = false;
        }
    }

    async function toggleIpRoute(id: string, enabled: boolean) {
        ipToggling = [...ipToggling, id];
        try {
            await api.setStaticRouteEnabled(id, enabled);
            await staticRoutesStore.refetch();
        } catch (e) {
            notifications.error(errorMessage(e, m.common_error()));
        } finally {
            ipToggling = ipToggling.filter((x) => x !== id);
        }
    }

    async function deleteIpRoute() {
        if (!ipDeleteId) return;
        const id = ipDeleteId;
        ipDeleteId = null;
        try {
            await api.deleteStaticRoute(id);

            notifications.success(m.routing_ip_deleted());
        } catch (e) {
            notifications.error(errorMessage(e, m.routing_error_delete()));
        }
    }

    function toggleIpSelect(id: string) {
        const next = new Set(ipSelected);
        if (next.has(id)) next.delete(id);
        else next.add(id);
        ipSelected = next;
    }

    function ipSelectAll() {
        ipSelected = new Set(ipRoutes.map(r => r.id));
    }

    function exitIpSelection() {
        ipSelectionMode = false;
        ipSelected = new Set();
        ipTunnelMode = false;
    }

    function downloadIpExport() {
        const selected = ipRoutes.filter(r => ipSelected.has(r.id));
        const portable = exportStaticRoutes(selected);
        downloadJson(portable, 'awg-ip-routes.json');
        notifications.success(m.routing_exported_routes({ count: portable.length }));
    }

    async function bulkIpToggle(enabled: boolean) {
        ipBulkLoading = true;
        try {
            let ok = 0, fail = 0;
            for (const id of ipSelected) {
                try { await api.setStaticRouteEnabled(id, enabled); ok++; } catch { fail++; }
            }

            if (fail > 0) notifications.warning(enabled ? m.routing_bulk_enabled_routes_partial({ ok, total: ok + fail, fail }) : m.routing_bulk_disabled_routes_partial({ ok, total: ok + fail, fail }));
            else notifications.success(enabled ? m.routing_bulk_enabled_routes({ count: ok }) : m.routing_bulk_disabled_routes({ count: ok }));
        } finally {
            ipBulkLoading = false;
        }
    }

    async function bulkIpDelete() {
        ipBulkLoading = true;
        try {
            let ok = 0, fail = 0;
            for (const id of ipSelected) {
                try { await api.deleteStaticRoute(id); ok++; } catch { fail++; }
            }

            exitIpSelection();
            if (fail > 0) notifications.warning(m.routing_bulk_deleted_routes_partial({ ok, total: ok + fail, fail }));
            else notifications.success(m.routing_bulk_deleted_routes({ count: ok }));
        } finally {
            ipBulkLoading = false;
            ipBulkDeleteConfirm = false;
        }
    }

    async function bulkIpChangeTunnel() {
        if (!ipBulkTunnelId) return;
        ipBulkLoading = true;
        try {
            let ok = 0, fail = 0;
            for (const id of ipSelected) {
                const route = ipRoutes.find(r => r.id === id);
                if (!route) continue;
                try { await api.updateStaticRoute({ ...route, tunnelID: ipBulkTunnelId }); ok++; } catch { fail++; }
            }

            ipTunnelMode = false;
            if (fail > 0) notifications.warning(m.routing_bulk_tunnel_routes_partial({ ok, total: ok + fail, fail }));
            else notifications.success(m.routing_bulk_tunnel_routes({ count: ok }));
        } finally {
            ipBulkLoading = false;
        }
    }

    async function handleIpImport(routes: (PortableStaticRoute & { tunnelID: string })[]) {
        let count = 0;
        for (const route of routes) {
            try {
                await api.createStaticRoute({
                    name: route.name,
                    subnets: route.subnets,
                    enabled: route.enabled,
                    iconUrl: route.iconUrl,
                    tunnelID: route.tunnelID,
                });
                count++;
            } catch (e) {
                notifications.error(m.routing_import_error({ name: route.name, message: e instanceof Error ? e.message : m.routing_unknown_error() }));
            }
        }
        ipImportOpen = false;
        if (count > 0) {
            notifications.success(m.routing_imported_routes({ count }));
        }
    }
</script>

<div class="section-header">
    {#if !ipSelectionMode}
        <span class="section-summary">
            {#if bodyLoading}
                …
            {:else}
                {m.routing_rules_active_summary({ count: boundRoutes.length, active: ipActiveCount })}{#if orphanRoutes.length > 0}, <span class="orphan-count">{m.routing_ip_orphan_count({ count: orphanRoutes.length })}</span>{/if}
            {/if}
        </span>
        <div class="section-buttons">
            <StoreStatusBadge store={staticRoutesStore} />
            {#if ipRoutes.length > 0}
                <Button variant="ghost" size="sm" disabled={bodyLoading} onclick={() => { ipSelectionMode = true; ipSelected = new Set(); }}>{m.common_select()}</Button>
            {/if}
            <RoutingRuleAddMenu
                disabled={bodyLoading}
                onmanual={() => {
                    editingIpRoute = null;
                    ipCreateOpen = true;
                }}
                importEnabled
                importLabel={m.routing_ip_import_set()}
                onimport={() => (ipImportOpen = true)}
            />
        </div>
    {:else}
        <div class="bulk-bar">
            <div class="bulk-bar-nav">
                <button class="bulk-btn bulk-btn-cancel" onclick={exitIpSelection} disabled={ipBulkLoading}>✕ {m.common_cancel()}</button>
                <span class="bulk-count">{m.routing_selected_count({ count: ipSelected.size })}</span>
                <button class="bulk-btn bulk-btn-select-all" onclick={ipSelectAll} disabled={ipBulkLoading}>{m.routing_select_all()}</button>
            </div>
            {#if !ipTunnelMode}
                <div class="bulk-bar-actions">
                    <button class="bulk-btn bulk-btn-enable" disabled={ipSelected.size === 0 || ipBulkLoading} onclick={() => bulkIpToggle(true)}>{m.common_enable()}</button>
                    <button class="bulk-btn bulk-btn-disable" disabled={ipSelected.size === 0 || ipBulkLoading} onclick={() => bulkIpToggle(false)}>{m.common_disable()}</button>
                    <button class="bulk-btn bulk-btn-delete" disabled={ipSelected.size === 0 || ipBulkLoading} onclick={() => ipBulkDeleteConfirm = true}>{m.common_delete()}</button>
                    <button class="bulk-btn bulk-btn-tunnel" disabled={ipSelected.size === 0 || ipBulkLoading} onclick={() => { ipTunnelMode = true; ipBulkTunnelId = routingTunnels.find(t => t.available)?.id ?? ''; }}>{m.routing_bulk_tunnel()} ▾</button>
                    <button class="bulk-btn bulk-btn-export" disabled={ipSelected.size === 0 || ipBulkLoading} onclick={downloadIpExport}>{m.common_export()}</button>
                </div>
            {:else}
                {@const ipBulkTunnelOpts: DropdownOption[] = [
                    ...routingTunnels.filter(t => t.type === 'managed' && t.available).map((t) => ({ value: t.id, label: t.name })),
                    ...routingTunnels.filter(t => t.type === 'system' && t.available).map((t) => ({ value: t.id, label: routingTunnelLabel(t) })),
                ]}
                <div class="bulk-tunnel-bar">
                    <span class="bulk-tunnel-label">{m.routing_bulk_tunnel_label()}</span>
                    <div class="bulk-tunnel-select">
                        <Dropdown
                            bind:value={ipBulkTunnelId}
                            options={ipBulkTunnelOpts}
                            disabled={ipBulkLoading}
                            fullWidth
                        />
                    </div>
                    <button class="bulk-tunnel-apply" disabled={ipBulkLoading} onclick={bulkIpChangeTunnel}>{m.routing_bulk_apply({ count: ipSelected.size })}</button>
                    <button class="bulk-tunnel-close" onclick={() => ipTunnelMode = false}>✕</button>
                </div>
            {/if}
        </div>
    {/if}
</div>

{#if bodyLoading}
    <RoutingTabBodySkeleton />
{:else if ipRoutes.length === 0}
    <div class="empty-hint">{m.routing_ip_empty()}</div>
{:else}
    {#if orphanRoutes.length > 0}
        <div class="orphan-section">
            <h4 class="orphan-header">{m.routing_orphan_title({ count: orphanRoutes.length })}</h4>
            <p class="orphan-hint">{m.routing_orphan_hint_ip()}</p>
            <div class="route-grid">
                {#each orphanRoutes as route (route.id)}
                    <IpRouteCard
                        {route}
                        tunnels={routingTunnels}
                        ontoggle={(enabled) => toggleIpRoute(route.id, enabled)}
                        onedit={() => { editingIpRoute = route; ipCreateOpen = true; }}
                        ondelete={() => ipDeleteId = route.id}
                        toggleLoading={ipToggling.includes(route.id)}
                        selectable={ipSelectionMode}
                        selected={ipSelected.has(route.id)}
                        onselect={() => toggleIpSelect(route.id)}
                        onicon={() => { pickingForRoute = route; iconPickerOpen = true; }}
                    />
                {/each}
            </div>
        </div>
    {/if}

    {#if boundRoutes.length > 0}
        <div class="route-grid">
            {#each boundRoutes as route (route.id)}
                <IpRouteCard
                    {route}
                    tunnels={routingTunnels}
                    ontoggle={(enabled) => toggleIpRoute(route.id, enabled)}
                    onedit={() => { editingIpRoute = route; ipCreateOpen = true; }}
                    ondelete={() => ipDeleteId = route.id}
                    toggleLoading={ipToggling.includes(route.id)}
                    selectable={ipSelectionMode}
                    selected={ipSelected.has(route.id)}
                    onselect={() => toggleIpSelect(route.id)}
                    onicon={() => { pickingForRoute = route; iconPickerOpen = true; }}
                />
            {/each}
        </div>
    {/if}
{/if}

<IpRouteEditModal
    open={ipCreateOpen}
    route={editingIpRoute}
    tunnels={routingTunnels}
    saving={ipSaving}
    onsave={saveIpRoute}
    onclose={() => { ipCreateOpen = false; editingIpRoute = null; }}
/>

<IpRouteImportModal
    bind:open={ipImportOpen}
    existingNames={ipRoutes.map(r => r.name)}
    tunnels={routingTunnels}
    onclose={() => ipImportOpen = false}
    onimport={handleIpImport}
/>

{#if ipDeleteId}
    {@const routeToDelete = ipRoutes.find(r => r.id === ipDeleteId)}
    <ConfirmModal
        open={true}
        title={m.routing_delete_title()}
        message={m.routing_ip_delete_message({ name: routeToDelete?.name ?? ipDeleteId })}
        onConfirm={() => deleteIpRoute()}
        onClose={() => ipDeleteId = null}
    />
{/if}

{#if ipBulkDeleteConfirm}
    <ConfirmModal
        open={true}
        title={m.routing_delete_title()}
        message={m.routing_ip_bulk_delete_message({ count: ipSelected.size })}
        onConfirm={bulkIpDelete}
        onClose={() => ipBulkDeleteConfirm = false}
    />
{/if}

{#if pickingForRoute}
    <IconPickerModal
        open={iconPickerOpen}
        iconUrl={pickingForRoute.iconUrl}
        ruleName={pickingForRoute.name}
        onclose={() => { iconPickerOpen = false; pickingForRoute = null; }}
        onapply={async (newUrl) => {
            if (!pickingForRoute) return;
            const route = pickingForRoute;
            iconPickerOpen = false;
            pickingForRoute = null;
            try {
                await api.updateStaticRoute({ ...route, iconUrl: newUrl ?? undefined });
                notifications.success(newUrl ? m.routing_icon_changed() : m.routing_icon_reset());
            } catch (e) {
                notifications.error(errorMessage(e, m.routing_icon_update_failed()));
            }
        }}
    />
{/if}

<style>
    .orphan-section {
        margin-bottom: 18px;
    }

    .orphan-header {
        font-size: 0.8125rem;
        font-weight: 600;
        color: var(--warn, #d08770);
        margin: 0 0 4px 0;
        text-transform: uppercase;
        letter-spacing: 0.05em;
    }

    .orphan-hint {
        font-size: 0.75rem;
        color: var(--text-muted);
        margin: 0 0 10px 0;
    }

    .orphan-count {
        color: var(--warn, #d08770);
        font-weight: 500;
    }
</style>
