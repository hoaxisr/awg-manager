<script lang="ts">
    import { m } from '$lib/i18n';
    import { onMount, onDestroy } from 'svelte';
    import { get } from 'svelte/store';
    import { selectedView } from '$lib/components/layout/navPreferences';
    import { activeNavItemId, byId } from '$lib/components/layout/navMenu';
    import { beforeNavigate, goto } from '$app/navigation';
    import { browser } from '$app/environment';
    import { page } from '$app/stores';
    import {
        routing,
        subscribeRouting,
        invalidateAllRouting,
        routingClientVpnTabReady,
    } from '$lib/stores/routing';
    import { singboxRouter as singboxRouterStore } from '$lib/stores/singboxRouter';
    import { systemInfo } from '$lib/stores/system';
    import { api } from '$lib/api/client';
    import { notifications } from '$lib/stores/notifications';
    import { PageContainer, PageHeader } from '$lib/components/layout';
    import { Star } from 'lucide-svelte';
    import { Tabs, Button, IconButton, Modal } from '$lib/components/ui';
    import AccessPoliciesTab from './AccessPoliciesTab.svelte';
    import ClientRoutesTab from './ClientRoutesTab.svelte';
    import { SingboxRouterRedesignPage } from '$lib/components/sb-router';
    import { AutolistTab } from '$lib/components/autolist';
    import { autolistStatus } from '$lib/stores/autolist';
    import FakeIPTab from '$lib/components/fakeip/FakeIPTab.svelte';
    import ModeSwitchHost from '$lib/components/routing/ModeSwitchHost.svelte';
    import { modeSwitch, modeSwitchBusy } from '$lib/stores/modeSwitch';
    import GeoDataTab from './GeoDataTab.svelte';
    import FircRouterPanel from './FircRouterPanel.svelte';
    import { hasUnsavedFircUi } from '$lib/firc-ui/FircUiRoot.svelte';
    import { fircOwnsRouting as engineIsFirc, fircStatus, fircStatusError, refreshFircStatus, watchFircStatus } from '$lib/stores/firc';
    import { LoadingSpinner } from '$lib/components/layout';
    import { settings } from '$lib/stores/settings';

    // Per-section polling stores — subscribe here so all 8 fetch while
    // the routing page is open. Unsubscribed on destroy to stop polling.
    let unsubRouting: (() => void) | null = null;
    let unsubFircStatus: (() => void) | null = null;

    onMount(() => {
        unsubRouting = subscribeRouting();
        // Включить или остановить AWGM Route могут из другой вкладки: без
        // подсказки разделы sing-box прятались бы по старому статусу.
        unsubFircStatus = watchFircStatus();
        // Prime sing-box router status so the tab badge count is correct
        // immediately on page load instead of waiting for the next polling
        // tick after the user actually clicks into the sing-box sub-tab.
        void singboxRouterStore.reloadStatus();
        // Settings must be primed too (issue #420): the TProxy/FakeIP chip
        // mute-XOR reads `enabled && routingMode`, and routingMode lives in
        // settings. Without this the dormant mode's chip rendered as active
        // until the user first visited a sing-box tab (which runs loadAll).
        void singboxRouterStore.reloadSettings();
        void loadGeoFileCount();
    });
    $effect(() => {
        if (!browser) return;
        const tab = $page.url.searchParams.get('tab');
        if (tab !== null && !(ROUTING_TABS as readonly string[]).includes(tab)) {
            // Закладка на снятую вкладку (hrneo): пока параметр в адресе, Tabs
            // ждёт её появления и выбор пользователя в адрес не пишет.
            const url = new URL($page.url);
            url.searchParams.delete('tab');
            void goto(url, { replaceState: true, keepFocus: true, noScroll: true });
        }
    });
    onDestroy(() => {
        unsubRouting?.();
        unsubFircStatus?.();
    });

    const ROUTING_TABS = ['geodata', 'policy', 'clientvpn', 'firc', 'singbox', 'fakeip', 'autolist'] as const;
    type RoutingTab = (typeof ROUTING_TABS)[number];

    // «Любимая» вкладка — открывается первой вместо FIRC. Per-browser
    // удобство, поэтому localStorage, а не настройки роутера.
    const TAB_MEMORY_KEY = 'routing-sections';
    const FAVORITE_TAB_KEY = 'awgm.routing.favoriteTab';

    function loadFavoriteTab(): RoutingTab | null {
        try {
            const v = localStorage.getItem(FAVORITE_TAB_KEY);
            return ROUTING_TABS.includes(v as RoutingTab) ? (v as RoutingTab) : null;
        } catch {
            return null;
        }
    }

    // Снимок на старте: решает стартовую вкладку и автовыбор FakeIP;
    // клики по звезде в этом визите на них уже не влияют.
    const savedFavoriteTab = loadFavoriteTab();
    let favoriteTab = $state<RoutingTab | null>(savedFavoriteTab);

    function toggleFavoriteTab(): void {
        favoriteTab = favoriteTab === activeTab ? null : activeTab;
        try {
            if (favoriteTab) localStorage.setItem(FAVORITE_TAB_KEY, favoriteTab);
            else localStorage.removeItem(FAVORITE_TAB_KEY);
        } catch {
            /* quota / private mode — выбор живёт до перезагрузки */
        }
    }

    // Вкладка из ссылки — сразу: иначе сперва монтируется стартовая и шлёт
    // свои запросы (F890).
    function tabFromUrl(): RoutingTab | null {
        const v = browser ? new URL(window.location.href).searchParams.get('tab') : null;
        return ROUTING_TABS.includes(v as RoutingTab) ? (v as RoutingTab) : null;
    }

    const urlTab = tabFromUrl();
    // Стартовая вкладка: из адреса, любимая, иначе AWGM Route.
    const startTab: RoutingTab = urlTab ?? savedFavoriteTab ?? 'firc';
    let activeTab = $state(startTab);
    // Вкладка по умолчанию убирается из адреса.
    const defaultTab = $derived(favoriteTab ?? 'firc');
    // Любимая вкладка важнее памяти вкладок.
    const restoreTabMemory = savedFavoriteTab === null;

    // ?policy=Policy1 — прямой переход из настроек sing-box в редактор
    // конкретной политики (#573).
    let deepLinkPolicy = $derived($page.url.searchParams.get('policy'));

    let singboxInstalled = $derived($systemInfo.data?.singbox?.installed ?? false);

    // awgmautolist: вкладка видна всегда, когда статус получен, — и
    // неустановленному сателлиту (там кнопка установки), и отключённому.
    // Но автолист работает только с маршрутизацией sing-box: без установленного
    // sing-box кандидаты бессмысленны, поэтому вкладки не показываем.
    let autolistWaitingCount = $derived($autolistStatus.data?.waitingCandidates ?? 0);
    let autolistAvailable = $derived($autolistStatus.data != null && singboxInstalled);

    $effect(() => {
        selectedView.set({ path: '/routing', view: activeTab });
        return () => selectedView.set(null);
    });
    function dirtyTab() {
        return (
            (activeTab === 'singbox' && get(singboxRouterStore.staging)?.hasDraft) ||
            (activeTab === 'firc' && hasUnsavedFircUi())
        );
    }
    let approved: string | null = null;
    beforeNavigate(({ to, cancel }) => {
        approved = null;
        const target = to?.url.pathname === '/routing' ? (to.url.searchParams.get('tab') ?? defaultTab) : null;
        if (target === activeTab) return;
        if (modeSwitchBusy(get(modeSwitch))) {
            cancel();
            return;
        }
        if (!dirtyTab()) return;
        const reason =
            activeTab === 'firc'
                ? m.routing_page_unsaved_firc()
                : [m.routing_page_unsaved_pre(), m.routing_page_unsaved_strong(), m.routing_page_unsaved_post()].join(
                      ' ',
                  );
        if (!window.confirm(reason)) {
            cancel();
            return;
        }
        approved = target;
    });
    let pendingTab = $state<string | null>(null);

    function requestTab(id: string): void {
        if (modeSwitchBusy(get(modeSwitch))) return;
        if (approved === id) {
            approved = null;
            activeTab = id as RoutingTab;
            return;
        }
        if (activeTab !== id && dirtyTab()) {
            pendingTab = id;
            return;
        }
        activeTab = id as typeof activeTab;
    }
    function confirmLeave(): void {
        if (pendingTab) activeTab = pendingTab as typeof activeTab;
        pendingTab = null;
    }

    // In fakeip-tun mode, land on the FakeIP tab instead of the tproxy-
    // oriented default — the tproxy view would show the engine as "running"
    // while the tproxy slot is disabled, which is misleading. The FakeIP UI
    // now lives as a tab on THIS page, so we just select it (activeTab is
    // the page's tab source-of-truth; the Tabs component syncs ?tab=fakeip
    // outbound). We deliberately do NOT goto('/fakeip') — that route now
    // bounces back to /routing?tab=fakeip and would create an infinite loop.
    //
    // One-shot (fakeipAutoSelected) so a manual switch to another tab sticks,
    // and skipped when the URL already carries an explicit ?tab= (deep-link)
    // so we never override a user's chosen tab. Guarded on singboxInstalled
    // (the same condition that renders the tab) so we never select a tab that
    // isn't there — fakeip-tun implies sing-box installed, but this keeps the
    // selection from racing ahead of systemInfo arriving.
    //
    // Gated on settings (primed by reloadSettings() in onMount), not on
    // `initialized`: that flag is set only by loadAll() of the sing-box tabs,
    // so on F5 / direct entry the auto-select never fired (F641). Decided once,
    // on the first settings snapshot — a later switch to fakeip-tun must not
    // yank the user off the tab they are on.
    const singboxSettings = singboxRouterStore.settings;
    let fakeipAutoSelected = false;
    $effect(() => {
        if (!browser) return;
        if (!$singboxSettings) return;
        if (!singboxInstalled) return;
        if (fakeipAutoSelected) return;
        fakeipAutoSelected = true;
        if ($singboxSettings.routingMode === 'fakeip-tun' && $singboxSettings.routingEngine !== 'firc') {
            const explicitTab = new URL(window.location.href).searchParams.get('tab');
            // Явно выбранная любимая вкладка важнее автовыбора.
            if (!explicitTab && savedFavoriteTab === null) {
                activeTab = 'fakeip';
            }
        }
    });

    // Data from SSE-driven store
    let accessPolicies = $derived($routing.accessPolicies);
    let policyDevices = $derived($routing.policyDevices);
    let policyInterfaces = $derived($routing.policyInterfaces);
    let clientRoutes = $derived($routing.clientRoutes);
    let routingTunnels = $derived($routing.tunnels);
    let missing = $derived($routing.missing);

    let refreshing = $state(false);
    async function handleRefresh() {
        if (refreshing) return;
        refreshing = true;
        try {
            const res = await api.refreshRouting();
            // Force every section store to refetch now (the backend also
            // posts resource:invalidated hints, but a local kick keeps the
            // UI responsive even if SSE happens to be lagging).
            invalidateAllRouting();
            if (res.missing.length === 0) {
                notifications.success(m.routing_page_refreshed());
            } else {
                notifications.warning(m.routing_page_missing({ items: res.missing.join(', ') }));
            }
        } catch (e) {
            notifications.error(m.routing_page_refresh_error({ message: (e as Error).message }));
        } finally {
            refreshing = false;
        }
    }

    // Derived: tab badges
    // null — ещё не прочитано.
    let geoFailed = $state(false);
    let geoFileCount = $state<number | null>(null);

    async function loadGeoFileCount() {
        try {
            const files = await api.getGeoFiles();
            geoFailed = false;
            geoFileCount = files?.length ?? 0;
        } catch {
            geoFailed = true;
            geoFileCount = 0;
        }
    }
    let clientActiveCount = $derived(clientRoutes.filter(r => r.enabled).length);
    let policyCount = $derived(accessPolicies.length);

    type TabChildItem = {
        id: string;
        label: string;
        badge?: number | string;
        badgeTone?: 'default' | 'success' | 'warning' | 'muted';
    };

    type TabItem = {
        id: string;
        label: string;
        badge?: number | string;
        badgeTone?: 'default' | 'success' | 'warning' | 'muted';
        separatorBefore?: boolean;
        children?: TabChildItem[];
    };

    function tabLeafIds(tab: TabItem): string[] {
        return tab.children?.map((c) => c.id) ?? [tab.id];
    }

    function tabsInclude(items: TabItem[], id: string): boolean {
        return items.some((it) => tabLeafIds(it).includes(id));
    }

    const singboxRouterStatus = singboxRouterStore.status;
    let singboxRuleCount = $derived($singboxRouterStatus?.ruleCount ?? 0);

    // Работает только один из движков: при включённом AWGM Route разделы
    // sing-box (TProxy, FakeIP, Автолист) не показываем.
    const fircOwnsRouting = $derived(engineIsFirc($fircStatus, $singboxSettings?.routingEngine));
    const singboxSectionsVisible = $derived(singboxInstalled && !fircOwnsRouting);
    // Пока движок неизвестен или выбран AWGM Route, разделы sing-box не
    // монтируем: их запросы ушли бы к выключенному движку.
    const singboxContentHeld = $derived(
        (activeTab === 'singbox' || activeTab === 'fakeip' || activeTab === 'autolist') &&
            (fircOwnsRouting || ($fircStatus === null && $singboxSettings === null)),
    );

    const showSingboxTproxy = $derived(singboxSectionsVisible);
    const showSingboxFakeip = $derived(singboxSectionsVisible);
    const singboxMenuChildren = $derived(
        (
            [
                showSingboxTproxy
                    ? { id: 'singbox', label: 'TProxy', badge: singboxRuleCount }
                    : null,
                showSingboxFakeip ? { id: 'fakeip', label: 'FakeIP' } : null,
                // Автолист работает с маршрутизацией sing-box, поэтому его
                // вкладка живёт в той же группе: Sing-box · Автолист.
                autolistAvailable && !fircOwnsRouting
                    ? { id: 'autolist', label: m.routing_page_tab_autolist(), badge: autolistWaitingCount }
                    : null,
            ] as (TabChildItem | null)[]
        ).filter((c): c is TabChildItem => c !== null),
    );

    let tabItems = $derived(
        ([
            {
                id: 'firc',
                label: 'AWGM Route',
                badge: hasUnsavedFircUi() ? '•' : undefined,
                badgeTone: hasUnsavedFircUi() ? 'warning' : undefined,
            },
            // Sing-box modes as one dropdown chip (same pattern as tunnels page).
            singboxMenuChildren.length > 0
                ? {
                        id: singboxMenuChildren[0].id,
                        label: 'Sing-box',
                        separatorBefore: true,
                        children: singboxMenuChildren,
                    }
                : null,
            { id: 'clientvpn', label: m.routing_page_tab_clientvpn(), badge: clientActiveCount, separatorBefore: true },
            { id: 'policy', label: m.routing_page_tab_policy(), badge: policyCount },
            // awgmautolist — сателлит автосписка: живёт в группе Sing-box
            // (см. singboxMenuChildren), отдельной вкладки нет.
            // Файлы нужны sing-box, но и без него скачанное должно быть видно:
            // только здесь их удаляют и выключают автообновление.
            singboxInstalled || (geoFileCount ?? 0) > 0
                ? { id: 'geodata', label: m.routing_page_tab_geodata(), badge: geoFileCount ?? 0, separatorBefore: true }
                : null,
        ] as (TabItem | null)[])
            .filter((t): t is TabItem => t !== null)
    );

    // Explicit links remain selectable even when their component is unavailable.
    // Never mount the inactive engine to explain why it cannot be used.

    const unavailable = $derived(!tabsInclude(tabItems, activeTab) || singboxContentHeld);
    const loadingTarget = $derived(
        (!$systemInfo.data && $systemInfo.status !== 'error') ||
            (activeTab === 'geodata' && geoFileCount === null) ||
            (singboxInstalled &&
                activeTab !== 'geodata' &&
                $fircStatus === null &&
                !$fircStatusError &&
                $singboxSettings === null) ||
            (activeTab === 'autolist' &&
                singboxSectionsVisible &&
                !$autolistStatus.lastFetchedAt &&
                $autolistStatus.status !== 'error'),
    );
    const unknown = $derived(
        !$systemInfo.data || (activeTab === 'geodata' && geoFailed) || (singboxInstalled && !fircOwnsRouting),
    );
    const message = $derived(
        unknown
            ? m.nav_unknown()
            : !singboxInstalled
              ? m.nav_missing()
              : fircOwnsRouting
                ? m.nav_blocked()
                : m.nav_unknown(),
    );
    async function retryTarget() {
        if (refreshing) return;
        refreshing = true;
        try {
            await Promise.allSettled([
                systemInfo.refetch(),
                refreshFircStatus(),
                singboxRouterStore.reloadSettings(),
                activeTab === 'geodata' && loadGeoFileCount(),
                activeTab === 'autolist' && singboxSectionsVisible && autolistStatus.refetch(),
            ]);
        } finally {
            refreshing = false;
        }
    }
    const explicit = $derived($page.url.searchParams.get('tab'));
    const visibleTabs = $derived.by(() => {
        const items = [...tabItems];
        for (const target of [explicit, activeTab]) {
            if (!target || !ROUTING_TABS.includes(target as RoutingTab) || tabsInclude(items, target)) continue;
            const key = target === 'fakeip' ? 'singbox' : target;
            items.push({ id: target, label: byId.get(key)?.label() ?? target });
        }
        return items;
    });
    const deviceProxy = $derived(activeTab === 'fakeip' && $page.url.searchParams.get('chip') === 'inbounds');
    const showModes = $derived(!deviceProxy && (activeTab === 'singbox' || activeTab === 'fakeip'));

    function selectMode(id: string) {
        if (id === activeTab || modeSwitchBusy(get(modeSwitch))) return;
        const url = new URL($page.url);
        url.searchParams.set('tab', id);
        // Nested views belong to the previous mode.
        url.searchParams.delete('chip');
        void goto(url, { keepFocus: true, noScroll: true });
    }

    const sectionTitle = $derived(byId.get(activeNavItemId($page.url, activeTab) ?? '')?.label() ?? m.nav_routing());
</script>

<svelte:head>
    <title>{sectionTitle} - AWG Manager</title>
</svelte:head>

<PageContainer width="full">
    <div class="routing-page">
    <PageHeader title={sectionTitle}>
        {#snippet actions()}
            {#if activeTab !== 'policy' && activeTab !== 'autolist'}
                <Button variant="secondary" size="md" onclick={handleRefresh} disabled={refreshing} loading={refreshing}>
                    {#if missing.length > 0}
                        {m.routing_page_load_missing({ count: missing.length })}
                    {:else}
                        {m.common_refresh()}
                    {/if}
                </Button>
            {/if}
            <IconButton
                size="md"
                variant={favoriteTab === activeTab ? 'warm' : 'default'}
                ariaLabel={favoriteTab === activeTab ? m.routing_page_favorite_unset() : m.routing_page_favorite_set()}
                title={favoriteTab === activeTab ? m.routing_page_favorite_unset() : m.routing_page_favorite_set()}
                onclick={toggleFavoriteTab}
            >
                <Star size={16} strokeWidth={2} fill={favoriteTab === activeTab ? 'currentColor' : 'none'} aria-hidden="true" />
            </IconButton>
        {/snippet}
    </PageHeader>

    <Tabs
        headless
        tabs={visibleTabs}
        active={activeTab}
        onchange={(id) => requestTab(id)}
        urlParam="tab"
        persistKey={TAB_MEMORY_KEY}
        skipMemorySearchParams={['policy', 'rule', 'edit']}
        memoryReady={$settings !== null && $systemInfo.lastFetchedAt > 0 && (!singboxInstalled || $singboxSettings !== null)}
        restoreMemory={restoreTabMemory}
        defaultTab={defaultTab}
    />

    {#if showModes}
        <Tabs
            tabs={[{ id: 'singbox', label: 'TProxy', badge: singboxRuleCount }, { id: 'fakeip', label: 'FakeIP' }]}
            active={activeTab}
            onchange={selectMode}
            disabled={modeSwitchBusy($modeSwitch)}
        />
    {/if}

    {#if unavailable}
        {#if loadingTarget}<LoadingSpinner />
        {:else}
            <div class="unavailable">
                <p>{message}</p>
                {#if unknown}
                    <Button disabled={refreshing} onclick={retryTarget}>{m.common_retry()}</Button>
                {/if}
                <a href="/settings?tab=components">{m.nav_item_components()}</a>
            </div>
        {/if}
    {:else if activeTab === 'policy'}
            <AccessPoliciesTab
                {accessPolicies}
                {policyDevices}
                {policyInterfaces}
                missing={missing.includes('accessPolicies')}
                openPolicy={deepLinkPolicy}
            />
    {:else if activeTab === 'clientvpn'}
        <ClientRoutesTab
            {clientRoutes}
            {policyDevices}
            {routingTunnels}
            bodyLoading={!$routingClientVpnTabReady}
        />
    {:else if activeTab === 'geodata'}
        <GeoDataTab />
    {:else if activeTab === 'firc'}
        <FircRouterPanel />
    {:else if activeTab === 'singbox'}
        <SingboxRouterRedesignPage />
    {:else if activeTab === 'fakeip'}
        <FakeIPTab {deviceProxy} />
    {:else if activeTab === 'autolist'}
        <AutolistTab {policyDevices} />
    {/if}
    <ModeSwitchHost />
    </div>
</PageContainer>

<Modal
    open={pendingTab !== null}
    title={m.routing_page_unsaved_title()}
    size="sm"
    onclose={() => (pendingTab = null)}
>
    {#if activeTab === 'firc'}
        <p>{m.routing_page_unsaved_firc()}</p>
    {:else}
        <p>{m.routing_page_unsaved_pre()} <strong>{m.routing_page_unsaved_strong()}</strong>. {m.routing_page_unsaved_post()}</p>
    {/if}
    {#snippet actions()}
        <Button variant="ghost" size="md" onclick={() => (pendingTab = null)}>{m.routing_page_stay()}</Button>
        <Button variant="primary" size="md" onclick={confirmLeave}>{m.routing_page_leave()}</Button>
    {/snippet}
</Modal>

<style>
    .unavailable { padding: 1.25rem; background: var(--color-bg-primary); border-radius: 8px; }
    .unavailable a { color: var(--color-accent); }
	@media (max-width: 640px) {
		.routing-page :global(.page-header .actions) {
			display: grid;
			grid-template-columns: repeat(2, minmax(0, 1fr));
			align-items: stretch;
			gap: 0.5rem;
			width: 100%;
		}

		.routing-page :global(.page-header .actions .btn) {
			width: 100%;
			min-width: 0;
			justify-content: center;
		}
	}
</style>
