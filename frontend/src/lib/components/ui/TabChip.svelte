<script lang="ts">
    import { ChevronDown } from 'lucide-svelte';
    import { m } from '$lib/i18n';
    import TabBadge from './TabBadge.svelte';
    import TabsMenu from './TabsMenu.svelte';
    import { hasHiddenItems, isMenuTab, leafIds, type Tab, type TabChild } from './tabs-model';

    interface Props {
        tab: Tab;
        /** false — копия для замера ширины: без нажатий и подсветки. */
        interactive: boolean;
        active: string;
        /** Пункт группы, показанный на её чипе. */
        current: TabChild | undefined;
        menuOpen?: boolean;
        disabled: boolean;
        onmenu?: () => void;
        onselect: (id: string) => void;
    }

    let { tab, interactive, active, current, menuOpen = false, disabled, onmenu, onselect }: Props = $props();

    const menu = $derived(isMenuTab(tab));
    const open = $derived(interactive && menuOpen);
    const selected = $derived(interactive && leafIds(tab).includes(active));
    const hidden = $derived(menu && hasHiddenItems(tab, current?.id));
    const leaf = $derived(tab.children?.[0]);
</script>

{#if menu}
    <div class="menu-tab-wrap">
        <button
            type="button"
            class="tab menu-tab"
            class:active={selected}
            class:open
            tabindex={interactive ? undefined : -1}
            disabled={interactive && disabled}
            title={hidden ? m.ui_tabs_hidden_items() : undefined}
            aria-haspopup="menu"
            aria-expanded={open}
            aria-current={selected ? 'true' : undefined}
            onclick={interactive ? onmenu : undefined}
        >
            <span class="menu-tab-label">{tab.label}</span>
            {#if current}
                <span class="menu-tab-current">{current.label}</span>
            {/if}
            {#if (current?.badge ?? tab.badge) !== undefined}
                <TabBadge
                    badge={(current?.badge ?? tab.badge)!}
                    tone={current?.badgeTone ?? tab.badgeTone}
                    label={current?.badgeLabel ?? tab.badgeLabel}
                    onActive={selected}
                />
            {/if}
            {#if hidden}
                <span class="tab-dot" aria-hidden="true"></span>
            {/if}
            <ChevronDown size={14} strokeWidth={2.5} class="menu-chevron" />
        </button>
        {#if open}
            <TabsMenu items={tab.children ?? []} {active} align="left" {onselect} />
        {/if}
    </div>
{:else}
    <button
        type="button"
        class="tab"
        class:active={selected}
        aria-current={selected ? 'true' : undefined}
        tabindex={interactive ? undefined : -1}
        disabled={interactive && disabled}
        onclick={interactive ? () => onselect(leaf?.id ?? tab.id) : undefined}
    >
        {leaf?.label ?? tab.label}
        {#if (leaf?.badge ?? tab.badge) !== undefined}
            <TabBadge
                badge={(leaf?.badge ?? tab.badge)!}
                tone={leaf?.badgeTone ?? tab.badgeTone}
                label={leaf?.badgeLabel ?? tab.badgeLabel}
                onActive={selected}
            />
        {/if}
    </button>
{/if}

<style>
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

    .tab:disabled {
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
</style>
