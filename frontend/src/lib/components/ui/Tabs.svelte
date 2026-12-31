<script lang="ts">
    import { page } from '$app/stores';
    import { ChevronDown } from 'lucide-svelte';
    import TabBadge from './TabBadge.svelte';
    import TabChip from './TabChip.svelte';
    import { TabsSync } from './tabs-sync.svelte';
    import { TabsFit } from './tabs-fit.svelte';
    import TabsMenu from './TabsMenu.svelte';
    import { flattenTabs, isMenuTab, leafIds, type Tab } from './tabs-model';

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

    let overflowOpen = $state(false);
    let menuOpenId = $state<string | null>(null);

    let anyDropdownOpen = $derived(overflowOpen || menuOpenId !== null);
    let flatTabs = $derived(flattenTabs(tabs));
    let hasMenus = $derived(tabs.some(isMenuTab));

    // Порядок создания — порядок эффектов: сначала память и адрес, потом замер.
    const sync = new TabsSync({
        tabs: () => tabs,
        active: () => active,
        onchange: () => onchange,
        url: () => $page.url,
        urlParam: () => urlParam,
        defaultTab: () => defaultTab,
        keepDefaultInUrl: () => keepDefaultInUrl,
        memoryReady: () => memoryReady,
        persistKey: () => persistKey,
        skipMemorySearchParams: () => skipMemorySearchParams,
        restoreMemory: () => restoreMemory,
    });
    const fit = new TabsFit({ active: () => active, flatTabs: () => flatTabs, hasMenus: () => hasMenus });

    let rowTabs = $derived(fit.expanded ? flatTabs : tabs);
    let visibleTabs = $derived(rowTabs.slice(0, fit.visibleCount));
    let overflowTabs = $derived(rowTabs.slice(fit.visibleCount));
    // Пояснённая отметка скрытой вкладки: иначе о ней не узнать, не открыв список.
    let hiddenMark = $derived(flattenTabs(overflowTabs).find((t) => t.badgeLabel));
    let hasOverflowActive = $derived(overflowTabs.some((t) => isTabActive(t)));

    function isTabActive(tab: Tab): boolean {
        return leafIds(tab).includes(active);
    }

    // Пункт на чипе нужен только группе-меню.
    function currentChild(tab: Tab) {
        return isMenuTab(tab) ? sync.menuChild(tab) : undefined;
    }

    function selectTab(id: string) {
        overflowOpen = false;
        menuOpenId = null;
        sync.picked();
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
            const target = sync.menuChild(tab)?.id ?? tab.id;
            selectTab(target);
            return;
        }
        toggleMenu(tab);
    }

    // Close dropdowns on outside click or ESC. Document-level listeners
    // (vs. a backdrop element) avoid dimming the page and keep the z-stack
    // flat — see styles/tokens.css z-index scale.
    $effect(() => {
        if (!anyDropdownOpen) return;
        function handleOutside(e: MouseEvent) {
            if (!fit.containerEl?.contains(e.target as Node)) {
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

<!-- Копии чипов для замера ширины. -->
{#snippet measured(list: Tab[])}
    {#each list as tab, i (tab.id)}
        {#if tab.separatorBefore && i > 0}
            <span class="tab-separator"></span>
        {/if}
        <TabChip {tab} interactive={false} {active} current={currentChild(tab)} {disabled} onselect={selectTab} />
    {/each}
{/snippet}

<div class="overflow-tabs" class:has-dropdown={anyDropdownOpen} bind:this={fit.containerEl}>
    <!-- Hidden measurement row -->
    <div class="measure-row" bind:this={fit.measureEl} aria-hidden="true">
        {@render measured(tabs)}
    </div>
    {#if hasMenus}
        <div class="measure-row" bind:this={fit.flatMeasureEl} aria-hidden="true">
            {@render measured(flatTabs)}
        </div>
    {/if}

    <div class="tab-row">
        {#each visibleTabs as tab, i (tab.id)}
            {#if tab.separatorBefore && i > 0}
                <span class="tab-separator" aria-hidden="true"></span>
            {/if}
            <TabChip
                {tab}
                interactive
                {active}
                current={currentChild(tab)}
                menuOpen={menuOpenId === tab.id}
                {disabled}
                onmenu={() => onMenuTabClick(tab)}
                onselect={selectTab}
            />
        {/each}

        {#if overflowTabs.length > 0}
            <div class="more-wrap">
                <button
                    type="button"
                    class="more-chip"
                    class:has-active={hasOverflowActive}
                    {disabled}
                    aria-haspopup="menu"
                    aria-expanded={overflowOpen}
                    onclick={() => {
                        menuOpenId = null;
                        overflowOpen = !overflowOpen;
                    }}
                >
                    +{overflowTabs.length}
                    <!-- Вместо стрелки, а не рядом: ширина под кнопку отведена заранее. -->
                    {#if hiddenMark}
                        <TabBadge badge={hiddenMark.badge ?? '!'} tone={hiddenMark.badgeTone} label={hiddenMark.badgeLabel} />
                    {:else}
                        <ChevronDown size={14} strokeWidth={2.5} style="transition: transform 0.15s;" />
                    {/if}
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

    .more-chip:disabled {
        opacity: 0.5;
        cursor: not-allowed;
    }

    .more-chip:hover {
        color: var(--accent-hover, var(--accent));
    }

    .more-chip.has-active {
        border-bottom-color: var(--accent);
    }
</style>
