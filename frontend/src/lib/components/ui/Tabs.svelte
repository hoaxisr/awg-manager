<script lang="ts">
    import { untrack } from 'svelte';
    import { goto } from '$app/navigation';
    import { page } from '$app/stores';
    import { ChevronDown } from 'lucide-svelte';
    import { m } from '$lib/i18n';
    import TabBadge from './TabBadge.svelte';
    import { tabMemoryKey, readTabMemory, writeTabMemory } from './tab-memory';
    import TabsMenu from './TabsMenu.svelte';
    import {
        countFitting,
        flattenTabs,
        hasHiddenItems,
        isMenuTab,
        leafIds,
        type MeasuredItem,
        type Tab,
        type TabChild,
    } from './tabs-model';

    interface Props {
        tabs: Tab[];
        active: string;
        onchange: (id: string) => void;
        /**
         * When set, syncs the active tab with this URL query param. The
         * primitive reads it on mount / on history navigation, and writes
         * to it on user clicks via goto({ replaceState: true }). Other
         * search params are preserved.
         */
        urlParam?: string;
        /**
         * Tab id treated as the page default. When the active tab equals
         * this value, the URL param is removed (clean URL). Defaults to
         * tabs[0]?.id.
         */
        defaultTab?: string;
        /** Keep the param for the default tab too: a bare URL opens another tab here (a pinned favorite). */
        keepDefaultInUrl?: boolean;
        /** Wait for installation/permission-dependent tabs before restoring. */
        memoryReady?: boolean;
        /** Opt in to remembering this row with a stable, feature-specific key. */
        persistKey?: string;
        /** Query params that indicate an explicit navigation outside tab memory. */
        skipMemorySearchParams?: string[];
        /** Explicit page preference, such as a pinned favorite, takes priority. */
        restoreMemory?: boolean;
        /** Whole row inert (e.g. while an operation runs); URL/memory sync is unaffected. */
        disabled?: boolean;
    }

    let { tabs, active, onchange, urlParam, defaultTab, keepDefaultInUrl = false, memoryReady = true, persistKey, skipMemorySearchParams = [], restoreMemory = true, disabled = false }: Props = $props();

    let containerEl: HTMLDivElement | undefined = $state();
    let measureEl: HTMLDivElement | undefined = $state();
    let flatMeasureEl: HTMLDivElement | undefined = $state();
    // Whole row fits with menu groups flattened into separate chips.
    let expanded = $state(false);
    let visibleCount = $state(Infinity);
    let overflowOpen = $state(false);
    let menuOpenId = $state<string | null>(null);
    let cachedContainerWidth = 0;
    // Last picked child per menu group — survives leaving to AWG/etc. (and reload).
    // One list per row, newest first; a group's entry is the first id that belongs
    // to it, so the group's id, label and child set may change with access level.
    let menuMemory = $state<string[] | null>(null);

    let anyDropdownOpen = $derived(overflowOpen || menuOpenId !== null);

    const MENU_MEMORY_PREFIX = 'ui.tabs.menuLast:';

    function storedMenuChildren(): string[] {
        if (menuMemory) return menuMemory;
        try {
            const raw = JSON.parse(localStorage.getItem(MENU_MEMORY_PREFIX + persistKey) ?? '[]');
            return Array.isArray(raw) ? raw : [];
        } catch {
            return []; // private mode, no storage, foreign value
        }
    }

    function rememberMenuChild(tab: Tab, childId: string) {
        if (!persistKey) return;
        const ids = leafIds(tab);
        if (!ids.includes(childId)) return;
        const stored = storedMenuChildren();
        if (stored.find((id) => ids.includes(id)) === childId) return;
        menuMemory = [childId, ...stored.filter((id) => id !== childId && !ids.includes(id))];
        try {
            localStorage.setItem(MENU_MEMORY_PREFIX + persistKey, JSON.stringify(menuMemory));
        } catch {
            /* private mode */
        }
    }

    function resolvedMenuChild(tab: Tab): TabChild | undefined {
        const kids = tab.children;
        if (!kids?.length) return undefined;
        const activeHit = kids.find((c) => c.id === active);
        if (activeHit) return activeHit;
        const mem = persistKey ? storedMenuChildren().find((id) => kids.some((c) => c.id === id)) : undefined;
        return kids.find((c) => c.id === mem) ?? kids[0];
    }

    // Gates the outbound URL writer until the inbound effect has had a chance
    // to apply (or rule out) the value from the URL. Conditional tabs whose
    // visibility depends on async stores ($systemInfo.isOS5,
    // $systemInfo.singbox.installed) arrive AFTER mount,
    // so a deep-linked `?tab=policy` may not yet match any known tab on the
    // first inbound run. Without this flag, the outbound effect would
    // overwrite `?tab=policy` with the default tab's empty URL before the
    // conditional tab appears, losing the deep-link value.
    let urlConsumed = $state(false);
    // The remembered tab is restored once, when the page reports its tabs as
    // known (memoryReady), or never if a click or a `?urlParam=` value (even an
    // unknown one) comes first. A remembered tab that appears later does not
    // pull the user away.
    let memoryChecked = $state(false);

    // Returns false while restore is pending: the outbound URL writer holds off,
    // so a parent's early bounce off a hidden default tab (OS4 `dns`) does not
    // land in the URL and cancel the restore. Cost: if memoryReady never comes
    // (status fetch failed), parent switches skip the URL until the first click.
    function restoreLastTab(): boolean {
        if (!persistKey || memoryChecked) return true;
        if (!memoryReady) return false;
        memoryChecked = true;
        // Caller deep-link params and an explicit page preference win.
        const query = $page.url.searchParams;
        if (!restoreMemory || skipMemorySearchParams.some((key) => query.has(key))) return true;
        const saved = readTabMemory(tabMemoryKey(persistKey), tabs.flatMap(leafIds));
        if (saved && saved !== untrack(() => active)) onchange(saved);
        return true;
    }

    // Persist the open tab once restore is settled, like the menu child below:
    // clicks, URL and parent switches alike. A rejected click leaves `active`
    // unchanged and is not stored.
    $effect(() => {
        if (persistKey && memoryChecked) writeTabMemory(tabMemoryKey(persistKey), active);
    });

    function findTabForId(id: string): Tab | undefined {
        return tabs.find((t) => leafIds(t).includes(id));
    }

    function isTabActive(tab: Tab): boolean {
        return leafIds(tab).includes(active);
    }

    function activeChild(tab: Tab): TabChild | undefined {
        return tab.children?.find((c) => c.id === active);
    }

    // Persist last child while the group is active (incl. URL / programmatic switches).
    $effect(() => {
        for (const tab of tabs) {
            if (!isMenuTab(tab)) continue;
            const child = activeChild(tab);
            if (child) rememberMenuChild(tab, child.id);
        }
    });

    function writeUrl(id: string) {
        if (!urlParam) return;
        const url = new URL($page.url);
        const fallback = defaultTab ?? tabs[0]?.id;
        if (id === fallback && !keepDefaultInUrl) {
            url.searchParams.delete(urlParam);
        } else {
            url.searchParams.set(urlParam, id);
        }
        const nextSearch = url.searchParams.toString();
        const currentSearch = $page.url.searchParams.toString();
        if (
            url.pathname === $page.url.pathname &&
            nextSearch === currentSearch &&
            url.hash === $page.url.hash
        ) return;
        const target = url.pathname + (nextSearch ? `?${nextSearch}` : '') + url.hash;
        void goto(target, { replaceState: true, keepFocus: true, noScroll: true });
    }

    // Inbound sync: URL → onchange. Triggers on mount, browser back/forward,
    // and any external goto() touching this query param. Silently ignores
    // values that don't match a known tab id. `active` is read via untrack
    // so this effect does NOT re-fire when the parent updates active —
    // otherwise on a click the inbound effect would race the outbound one
    // (declaration order: inbound first), see stale URL, and override the
    // user's selection by calling onchange with the previous tab.
    //
    // Sets urlConsumed in every terminal branch except "tab not yet known" —
    // that branch leaves urlConsumed=false so outbound holds off until
    // `tabs` updates (effect re-fires on the tabs.find dependency).
    // The param going from a value to absent is a navigation to the bare page
    // (menu item, back button): open the default tab. Our own writeUrl drops the
    // param only for the default tab, so it never triggers a switch here.
    // Plain let on purpose: a reactive copy would re-run this effect.
    let prevFromUrl: string | null | undefined;
    $effect(() => {
        if (!urlParam) { urlConsumed = restoreLastTab(); return; }
        const fromUrl = $page.url.searchParams.get(urlParam);
        const wasSet = prevFromUrl != null;
        prevFromUrl = fromUrl;
        if (fromUrl == null) {
            const fallback = defaultTab ?? tabs[0]?.id;
            if (wasSet && fallback && fallback !== untrack(() => active)) onchange(fallback);
            urlConsumed = restoreLastTab();
            return;
        }
        memoryChecked = true;
        if (fromUrl === untrack(() => active)) { urlConsumed = true; return; }
        if (!findTabForId(fromUrl)) return;
        urlConsumed = true;
        onchange(fromUrl);
    });

    // Outbound sync: active prop → URL. Catches programmatic changes
    // (e.g. parent bouncing off a hidden tab). No-op when URL already
    // matches via writeUrl's own guard. Holds off until inbound has
    // consumed the URL value to avoid clobbering deep links to async tabs.
    $effect(() => {
        if (!urlParam) return;
        if (!urlConsumed) return;
        writeUrl(active);
    });

    let flatTabs = $derived(flattenTabs(tabs));
    let hasMenus = $derived(tabs.some(isMenuTab));
    let rowTabs = $derived(expanded ? flatTabs : tabs);
    let visibleTabs = $derived(rowTabs.slice(0, visibleCount));
    let overflowTabs = $derived(rowTabs.slice(visibleCount));
    let hasOverflowActive = $derived(overflowTabs.some((t) => isTabActive(t)));

    // Space reserved for the "+N" chip.
    const MORE_CHIP_WIDTH = 60;

    function measure(row: HTMLDivElement): MeasuredItem[] {
        // getBoundingClientRect() returns fractional pixels and, inside a
        // ResizeObserver callback, does not force an additional layout.
        // Children are tab chips plus span.tab-separator dividers. The
        // separator's horizontal margins are part of the row but not of its
        // rect; leaving them out let the row overflow by their sum.
        return (Array.from(row.children) as HTMLElement[]).map((el) => {
            const separator = el.tagName === 'SPAN';
            let width = el.getBoundingClientRect().width;
            if (separator) {
                const cs = getComputedStyle(el);
                width += parseFloat(cs.marginLeft) + parseFloat(cs.marginRight);
            }
            return { width, separator };
        });
    }

    // containerWidth is passed in from ResizeObserver entries (free — no forced
    // layout) and cached so the tabs-change effect can reuse the last known
    // width without reading offsetWidth again.
    function recalc(containerWidth = cachedContainerWidth) {
        if (!measureEl || containerWidth === 0) return;
        if (hasMenus && flatMeasureEl && countFitting(measure(flatMeasureEl), containerWidth, MORE_CHIP_WIDTH) === flatTabs.length) {
            expanded = true;
            visibleCount = Infinity;
            return;
        }
        expanded = false;
        const items = measure(measureEl);
        if (items.length === 0) return;
        visibleCount = countFitting(items, containerWidth, MORE_CHIP_WIDTH);
    }

    $effect(() => {
        // Re-run when tabs change (labels and badges move chip widths);
        // reuse cached container width so we don't force a redundant
        // layout read here.
        // The collapsed group chip shows the picked child's label and the
        // hidden-items dot, so its width follows `active` too.
        void flatTabs.map((t) => t.label + (t.badge ?? '')).join();
        void active;
        recalc();
    });

    $effect(() => {
        if (!containerEl) return;
        const ro = new ResizeObserver((entries) => {
            // contentRect.width comes free from the ResizeObserver — the
            // browser already computed layout, no forced reflow.
            cachedContainerWidth = entries[0].contentRect.width;
            recalc(cachedContainerWidth);
        });
        ro.observe(containerEl);
        return () => ro.disconnect();
    });

    function selectTab(id: string) {
        overflowOpen = false;
        menuOpenId = null;
        memoryChecked = true;
        onchange(id);
    }

    function toggleMenu(tab: Tab) {
        overflowOpen = false;
        if (menuOpenId === tab.id) {
            menuOpenId = null;
            return;
        }
        menuOpenId = tab.id;
    }

    function onMenuTabClick(tab: Tab) {
        if (!isMenuTab(tab)) {
            selectTab(tab.children?.[0]?.id ?? tab.id);
            return;
        }
        // Entering the group: restore last child (else first). Already inside: toggle menu.
        if (!isTabActive(tab)) {
            overflowOpen = false;
            menuOpenId = null;
            const target = resolvedMenuChild(tab)?.id ?? tab.id;
            selectTab(target);
            return;
        }
        toggleMenu(tab);
    }

    // Close dropdowns on outside click or ESC. Document-level listeners
    // (vs. a backdrop element) avoid dimming the page and keep the z-stack
    // flat — see app.css z-index scale.
    $effect(() => {
        if (!anyDropdownOpen) return;
        function handleOutside(e: MouseEvent) {
            if (!containerEl?.contains(e.target as Node)) {
                overflowOpen = false;
                menuOpenId = null;
            }
        }
        function handleKey(e: KeyboardEvent) {
            if (e.key === 'Escape') {
                overflowOpen = false;
                menuOpenId = null;
            }
        }
        document.addEventListener('mousedown', handleOutside);
        document.addEventListener('keydown', handleKey);
        return () => {
            document.removeEventListener('mousedown', handleOutside);
            document.removeEventListener('keydown', handleKey);
        };
    });
</script>

{#snippet tabChip(tab: Tab, interactive: boolean)}
    {@const menu = isMenuTab(tab)}
    {@const open = interactive && menuOpenId === tab.id}
    {@const current = menu ? resolvedMenuChild(tab) : activeChild(tab)}
    {@const hidden = menu && hasHiddenItems(tab, current?.id)}
    {#if menu}
        <div class="menu-tab-wrap">
            <button
                type="button"
                class="tab menu-tab"
                class:active={interactive && isTabActive(tab)}
                class:open
                tabindex={interactive ? undefined : -1}
                disabled={interactive && disabled}
                title={hidden ? m.ui_tabs_hidden_items() : undefined}
                aria-haspopup="menu"
                aria-expanded={open}
                onclick={interactive ? () => onMenuTabClick(tab) : undefined}
            >
                <span class="menu-tab-label">{tab.label}</span>
                {#if current}
                    <span class="menu-tab-current">{current.label}</span>
                {/if}
                {#if (current?.badge ?? tab.badge) !== undefined}
                    <TabBadge
                        badge={(current?.badge ?? tab.badge)!}
                        tone={current?.badgeTone ?? tab.badgeTone}
                        onActive={interactive && isTabActive(tab)}
                    />
                {/if}
                {#if hidden}
                    <span class="tab-dot" aria-hidden="true"></span>
                {/if}
                <ChevronDown size={14} strokeWidth={2.5} class="menu-chevron" />
            </button>
            {#if open}
                <TabsMenu items={tab.children ?? []} {active} align="left" onselect={selectTab} />
            {/if}
        </div>
    {:else}
        {@const leaf = tab.children?.[0]}
        <button
            type="button"
            class="tab"
            class:active={interactive && isTabActive(tab)}
            tabindex={interactive ? undefined : -1}
            disabled={interactive && disabled}
            onclick={interactive ? () => selectTab(leaf?.id ?? tab.id) : undefined}
        >
            {leaf?.label ?? tab.label}
            {#if (leaf?.badge ?? tab.badge) !== undefined}
                <TabBadge
                    badge={(leaf?.badge ?? tab.badge)!}
                    tone={leaf?.badgeTone ?? tab.badgeTone}
                    onActive={interactive && isTabActive(tab)}
                />
            {/if}
        </button>
    {/if}
{/snippet}

<div class="overflow-tabs" class:has-dropdown={anyDropdownOpen} bind:this={containerEl}>
    <!-- Hidden measurement row -->
    <div class="measure-row" bind:this={measureEl} aria-hidden="true">
        {#each tabs as tab, i (tab.id)}
            {#if tab.separatorBefore && i > 0}
                <span class="tab-separator"></span>
            {/if}
            {@render tabChip(tab, false)}
        {/each}
    </div>
    {#if hasMenus}
        <div class="measure-row" bind:this={flatMeasureEl} aria-hidden="true">
            {#each flatTabs as tab, i (tab.id)}
                {#if tab.separatorBefore && i > 0}
                    <span class="tab-separator"></span>
                {/if}
                {@render tabChip(tab, false)}
            {/each}
        </div>
    {/if}

    <div class="tab-row">
        {#each visibleTabs as tab, i (tab.id)}
            {#if tab.separatorBefore && i > 0}
                <span class="tab-separator" aria-hidden="true"></span>
            {/if}
            {@render tabChip(tab, true)}
        {/each}

        {#if overflowTabs.length > 0}
            <div class="more-wrap">
                <button
                    type="button"
                    class="more-chip"
                    class:has-active={hasOverflowActive}
                    {disabled}
                    onclick={() => {
                        menuOpenId = null;
                        overflowOpen = !overflowOpen;
                    }}
                >
                    +{overflowTabs.length}
                    <ChevronDown size={14} strokeWidth={2.5} style="transition: transform 0.15s;" />
                </button>

                {#if overflowOpen}
                    <TabsMenu items={flattenTabs(overflowTabs)} {active} align="right" onselect={selectTab} />
                {/if}
            </div>
        {/if}
    </div>
</div>

<style>
    /* Resting z-index 41 is intentionally raw, not a token. It creates a
       stacking context so sibling Tabs (on /routing — page-level + inner)
       paint in a predictable order, while staying BELOW
       --z-sticky-secondary (50) so sub-stickys like TunnelEditHeader paint
       over idle tab chips. When the dropdown opens, .has-dropdown bumps to
       --z-page-overlay so the dropdown lifts above sub-stickys. */
    /* contain: inline-size — the row's own width must not size the container
       it is measured against: inside a shrink-to-fit parent the expanded row
       would prop the container open and never collapse back. */
    .overflow-tabs {
        position: relative;
        z-index: 41;
        margin-bottom: 1rem;
        contain: inline-size;
    }

    .overflow-tabs.has-dropdown {
        z-index: var(--z-page-overlay);
    }

    .measure-row {
        display: flex;
        visibility: hidden;
        position: absolute;
        top: 0;
        left: 0;
        pointer-events: none;
        height: 0;
        overflow: hidden;
    }

    .tab-separator {
        align-self: center;
        width: 1px;
        height: 18px;
        margin: 0 0.75rem;
        background: var(--border);
        flex: 0 0 auto;
    }

    .tab-row {
        display: flex;
        align-items: stretch;
        border-bottom: 1px solid var(--border);
    }

    /* ndw: tabs/ndwu-tabs.tokens.scss — текст gray-80, наведение gray-60, выбранная — brand-50
       (подчёркивание вместо заливки brand-10: вкладки страниц в роутере подчёркнутые) */
    .tab {
        display: flex;
        align-items: center;
        gap: 0.375rem;
        padding: 0.625rem 1rem;
        background: none;
        border: none;
        border-bottom: 2px solid transparent;
        color: var(--ndwu-color-gray-80);
        font-size: 0.875rem;
        font-weight: 400;
        cursor: pointer;
        white-space: nowrap;
        transition: color 0.15s, border-color 0.15s;
    }

    .tab:hover:not(:disabled) {
        color: var(--ndwu-color-gray-60);
    }

    .tab:disabled,
    .more-chip:disabled {
        opacity: 0.5;
        cursor: not-allowed;
    }

    .tab.active {
        color: var(--ndwu-color-gray-80);
        font-weight: 500;
        border-bottom-color: var(--ndwu-color-brand-50);
    }

    .menu-tab-wrap {
        position: relative;
        display: flex;
        align-items: stretch;
    }

    .menu-tab-current {
        color: var(--text-muted);
        font-weight: 500;
        font-size: 0.8125rem;
        opacity: 0.85;
    }

    .menu-tab.active .menu-tab-current {
        color: var(--text-secondary, var(--text-muted));
        opacity: 1;
    }

    .menu-tab :global(.menu-chevron) {
        flex-shrink: 0;
        opacity: 0.65;
        transition: transform 0.15s;
    }

    .menu-tab.open :global(.menu-chevron) {
        transform: rotate(180deg);
    }

    .tab-dot {
        width: 0.5rem;
        height: 0.5rem;
        border-radius: 50%;
        background: var(--accent);
        flex-shrink: 0;
    }

    /* ─── More chip ─── */
    .more-wrap {
        position: relative;
        display: flex;
        align-items: stretch;
        margin-left: auto;
    }

    .more-chip {
        display: flex;
        align-items: center;
        gap: 0.25rem;
        padding: 0.5rem 0.75rem;
        background: none;
        border: none;
        border-bottom: 2px solid transparent;
        color: var(--accent);
        font-size: 0.8rem;
        font-weight: 600;
        cursor: pointer;
        white-space: nowrap;
        transition: color 0.15s, border-color 0.15s;
    }

    .more-chip:hover {
        color: var(--accent-hover, var(--accent));
    }

    .more-chip.has-active {
        border-bottom-color: var(--accent);
    }
</style>
