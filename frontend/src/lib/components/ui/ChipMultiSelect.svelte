<script lang="ts" module>
    export interface ChipOption {
        value: string;
        label?: string;
        // usedCount: how many *other* records already reference this value.
        // 0 / undefined = unused; > 0 = used elsewhere. The dropdown groups
        // unused entries on top and pushes used ones below a divider so the
        // picker stays scannable when most options are already in use.
        usedCount?: number;
    }
</script>

<script lang="ts">
    import { m } from '$lib/i18n';
    import { tick } from 'svelte';

    interface Props {
        values: string[];
        options: ChipOption[];
        onchange: (next: string[]) => void;
        placeholder?: string;
        allowOrphans?: boolean;
        disabled?: boolean;
    }

    let {
        values,
        options,
        onchange,
        placeholder,
        allowOrphans = false,
        disabled = false,
    }: Props = $props();

    let open = $state(false);
    let triggerEl = $state<HTMLButtonElement | null>(null);
    let containerEl = $state<HTMLDivElement | null>(null);
    let panelEl = $state<HTMLDivElement | null>(null);
    let searchInputEl = $state<HTMLInputElement | null>(null);
    let panelTop = $state(0);
    let panelBottom = $state(0);
    let flipUp = $state(false);
    let panelRight = $state(0);
    let panelWidth = $state(0);
    let panelMaxHeight = $state(0);
    let searchQuery = $state('');

    const selectedSet = $derived(new Set(values));
    const orphanValues = $derived(
        allowOrphans ? values.filter((v) => !options.find((o) => o.value === v)) : [],
    );
    const knownChips = $derived(
        values
            .map((v) => options.find((o) => o.value === v))
            .filter((o): o is ChipOption => o !== undefined),
    );
    const dropdownItems = $derived(options.filter((o) => !selectedSet.has(o.value)));
    const allSelected = $derived(dropdownItems.length === 0);

    const filteredItems = $derived.by(() => {
        const q = searchQuery.toLowerCase().trim();
        if (!q) return dropdownItems;
        return dropdownItems.filter((o) => {
            const text = (o.label ?? o.value).toLowerCase();
            return text.includes(q) || o.value.toLowerCase().includes(q);
        });
    });
    // Group split: unused options first (so users find fresh sets without
    // scrolling past 50 already-used ones), divider, then used options sorted
    // by usage descending. Sort key is stable on equal usedCount because
    // Array.prototype.sort in V8/JSC is stable for ES2019+.
    const unusedItems = $derived(
        filteredItems.filter((o) => !(o.usedCount && o.usedCount > 0)),
    );
    const usedItems = $derived(
        filteredItems
            .filter((o): o is ChipOption & { usedCount: number } =>
                Boolean(o.usedCount && o.usedCount > 0),
            )
            .sort((a, b) => b.usedCount - a.usedCount),
    );

    function portal(node: HTMLElement, target: HTMLElement = document.body) {
        target.appendChild(node);
        return {
            destroy() {
                if (node.parentNode === target) {
                    target.removeChild(node);
                }
            },
        };
    }

    // recomputePlacement positions the panel below the trigger by default,
    // but flips up when there's more room above. Crucially, panelMaxHeight is
    // derived from the *available* viewport space rather than a fixed `60vh`
    // — without this, opening the picker low on the page would push the
    // panel below the viewport edge, hiding the bottom items even though the
    // internal scroll appeared to be at its limit.
    function recomputePlacement() {
        const el = containerEl ?? triggerEl;
        if (!el) return;
        const r = el.getBoundingClientRect();
        const margin = 16;
        const spaceBelow = window.innerHeight - r.bottom - margin;
        const spaceAbove = r.top - margin;
        const wantedHeight = 400;
        // Flip up only when below is genuinely too cramped AND above offers
        // meaningfully more room. Avoids flicker when both sides are ~equal.
        // When flipping up, anchor by `bottom` (just above the trigger) so the
        // panel grows upward to its *content* height — anchoring by `top` at
        // (trigger - panelMaxHeight) detaches a short panel to the viewport
        // top, leaving a large gap below it.
        if (spaceBelow < wantedHeight && spaceAbove > spaceBelow) {
            flipUp = true;
            panelMaxHeight = Math.max(180, spaceAbove);
            panelBottom = window.innerHeight - r.top + 4;
        } else {
            flipUp = false;
            panelMaxHeight = Math.max(180, spaceBelow);
            panelTop = r.bottom + 4;
        }
        panelWidth = r.width;
        // Right-align the panel to the trigger's right edge so it grows
        // leftward and its right edge stays flush with the chip container
        // (never spilling past the parent card). `right` is the distance from
        // the viewport's right edge; max-width (CSS) caps leftward growth so a
        // very wide panel can't run off the left side.
        panelRight = Math.max(margin, window.innerWidth - r.right);
    }

    async function toggleOpen() {
        if (disabled || allSelected) return;
        open = !open;
        if (open) {
            searchQuery = '';
            await tick();
            recomputePlacement();
            searchInputEl?.focus();
        }
    }

    function addValue(v: string) {
        if (selectedSet.has(v)) return;
        onchange([...values, v]);
    }

    function removeValue(v: string) {
        onchange(values.filter((x) => x !== v));
    }

    function handleOutsideClick(e: MouseEvent) {
        if (!open) return;
        const target = e.target as Node | null;
        if (panelEl?.contains(target as Node)) return;
        if (triggerEl?.contains(target as Node)) return;
        open = false;
    }

    function handleScroll() {
        if (open) recomputePlacement();
    }

    function handleKeydown(e: KeyboardEvent) {
        if (e.key !== 'Escape' || !open) return;
        // Перехват на window — раньше всех: Modal ловит Esc на window, а
        // SideDrawer — на document, и без остановки Esc закрыл бы и их (F432).
        e.stopPropagation();
        // Two-stage Esc: first clear the search if any, then close. Matches
        // common search-dropdown UX so users don't lose their entire query
        // state when they only meant to dismiss the filter.
        if (searchQuery) {
            searchQuery = '';
            searchInputEl?.focus();
        } else {
            open = false;
            triggerEl?.focus();
        }
    }

    $effect(() => {
        if (!open) return;
        document.addEventListener('mousedown', handleOutsideClick);
        window.addEventListener('keydown', handleKeydown, true);
        window.addEventListener('scroll', handleScroll, true);
        window.addEventListener('resize', handleScroll);
        return () => {
            document.removeEventListener('mousedown', handleOutsideClick);
            window.removeEventListener('keydown', handleKeydown, true);
            window.removeEventListener('scroll', handleScroll, true);
            window.removeEventListener('resize', handleScroll);
        };
    });
</script>

<div class="picker">
    <!-- preventDefault на кликах по не-интерактивным частям: если компонент
         обёрнут в <label>, браузер по умолчанию форвардит такой клик в первый
         labelable-элемент — крестик первого чипа, «случайно» удаляя его
         (bug #446). Кнопки (крестики, «+») обрабатываются своими onclick. -->
    <!-- svelte-ignore a11y_no_static_element_interactions, a11y_click_events_have_key_events -->
    <div
        class="chips"
        bind:this={containerEl}
        onclick={(e) => {
            if (!(e.target as HTMLElement | null)?.closest('button')) e.preventDefault();
        }}
    >
        {#if values.length === 0}
            <span class="chips-placeholder">{placeholder ?? m.ui_chip_select_placeholder()}</span>
        {/if}
        {#each knownChips as opt (opt.value)}
            <span class="value-chip">
                <span class="chip-label">{opt.label ?? opt.value}</span>
                <button
                    type="button"
                    class="chip-remove"
                    aria-label={m.common_delete()}
                    onclick={() => removeValue(opt.value)}
                    {disabled}
                >×</button>
            </span>
        {/each}
        {#each orphanValues as v (v)}
            <span class="value-chip chip-orphan" title={m.ui_chip_select_orphan_title()}>
                <span class="chip-label">{v}</span>
                <span class="chip-orphan-badge">{m.ui_chip_select_orphan_badge()}</span>
                <button
                    type="button"
                    class="chip-remove"
                    aria-label={m.common_delete()}
                    onclick={() => removeValue(v)}
                    {disabled}
                >×</button>
            </span>
        {/each}
        <button
            type="button"
            class="trigger"
            bind:this={triggerEl}
            onclick={toggleOpen}
            disabled={disabled || allSelected}
            aria-haspopup="listbox"
            aria-expanded={open}
        >+</button>
    </div>
</div>

{#if open}
    <div
        use:portal
        class="panel"
        bind:this={panelEl}
        style="{flipUp ? `bottom: ${panelBottom}px` : `top: ${panelTop}px`}; right: {panelRight}px; min-width: {panelWidth}px; max-height: {panelMaxHeight}px;"
        role="listbox"
    >
        <div class="search-row">
            <input
                type="text"
                class="search-input"
                bind:this={searchInputEl}
                bind:value={searchQuery}
                placeholder={m.ui_chip_select_search_placeholder()}
                aria-label={m.ui_chip_select_search_aria()}
                autocomplete="off"
                spellcheck="false"
                inputmode="search"
            />
        </div>
        <div class="list">
            {#each unusedItems as opt (opt.value)}
                <button
                    type="button"
                    class="panel-item"
                    onclick={() => addValue(opt.value)}
                    role="option"
                    aria-selected="false"
                >
                    <span class="opt-label">{opt.label ?? opt.value}</span>
                </button>
            {/each}

            {#if usedItems.length > 0 && unusedItems.length > 0}
                <div class="group-divider">{m.ui_chip_select_used_divider()}</div>
            {/if}

            {#each usedItems as opt (opt.value)}
                <button
                    type="button"
                    class="panel-item panel-item-used"
                    onclick={() => addValue(opt.value)}
                    role="option"
                    aria-selected="false"
                    title={m.ui_chip_select_used_title({ count: opt.usedCount ?? 0 })}
                >
                    <span class="opt-label">{opt.label ?? opt.value}</span>
                    <span class="usage-badge">×{opt.usedCount}</span>
                </button>
            {/each}

            {#if filteredItems.length === 0}
                <div class="empty">{m.ui_chip_select_empty()}</div>
            {/if}
        </div>
    </div>
{/if}

<style>
    .picker {
        display: block;
    }
    .chips {
        display: flex;
        flex-wrap: wrap;
        gap: 0.3rem;
        align-items: center;
        box-sizing: border-box;
        padding: 0.35rem 0.6rem;
        /* Рамка как у полей роутера (Input/Dropdown). */
        background: var(--ndwu-color-gray-0);
        border: 1px solid var(--ndwu-color-gray-20);
        border-radius: 3px;
        min-height: 40px;
        transition: border-color var(--t-fast) ease;
    }
    .chips:focus-within {
        border-color: var(--ndwu-color-brand-50);
    }
    .chips-placeholder {
        color: var(--text-muted);
        font-size: 0.85rem;
        padding: 0 0.25rem;
    }
    /* Не .chip: имя занято утилитой Skeleton и app.css — их свойства протекали сюда. */
    .value-chip {
        display: inline-flex;
        align-items: center;
        gap: 0.25rem;
        padding: 0.15rem 0.45rem;
        background: var(--bg-tertiary, var(--surface-bg));
        border: 1px solid var(--border);
        /* Не 999px: у чипа в несколько строк текст упирался бы в углы. */
        border-radius: 0.75rem;
        font-family: ui-monospace, monospace;
        font-size: 0.78rem;
        font-weight: 600;
        line-height: calc(1 / 0.75);
        color: var(--text-primary);
    }
    .chip-label {
        overflow-wrap: anywhere;
    }
    .chip-orphan {
        border-color: var(--warning, #e0af68);
        background: rgba(224, 175, 104, 0.12);
    }
    .chip-orphan-badge {
        font-size: 0.65rem;
        font-weight: 600;
        color: var(--warning, #e0af68);
        text-transform: uppercase;
    }
    .chip-remove {
        background: none;
        border: none;
        color: var(--text-muted);
        cursor: pointer;
        font-size: 1rem;
        line-height: 1;
        padding: 0 0.15rem;
    }
    .chip-remove:hover {
        color: var(--text-primary);
    }
    .chip-remove:disabled {
        cursor: not-allowed;
        opacity: 0.5;
    }
    .trigger {
        background: none;
        border: 1px dashed var(--border);
        border-radius: 999px;
        color: var(--text-muted);
        cursor: pointer;
        font-size: 0.95rem;
        line-height: 1;
        padding: 0.15rem 0.55rem;
    }
    .trigger:hover:not(:disabled) {
        color: var(--text-primary);
        border-color: var(--accent, #3b82f6);
    }
    .trigger:disabled {
        cursor: not-allowed;
        opacity: 0.4;
    }
    .panel {
        position: fixed;
        max-width: calc(100vw - 32px);
        z-index: var(--z-floating);
        background: var(--bg-tertiary, var(--surface-bg));
        border: 1px solid var(--border-bright, var(--border));
        border-radius: 4px;
        box-shadow: 0 8px 32px rgba(0, 0, 0, 0.5);
        display: flex;
        flex-direction: column;
        /* min-height: 0 on flex children below lets the inner list shrink
           and scroll instead of overflowing the panel's clipped area. */
        overflow: hidden;
    }
    .search-row {
        flex: 0 0 auto;
        padding: 0.4rem 0.5rem;
        border-bottom: 1px solid var(--border);
        background: var(--bg-tertiary, var(--surface-bg));
    }
    .search-input {
        width: 100%;
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 4px;
        color: var(--text-primary);
        font-family: ui-monospace, monospace;
        font-size: 0.82rem;
        padding: 0.35rem 0.5rem;
        outline: none;
    }
    .search-input:focus {
        border-color: var(--accent, #3b82f6);
    }
    .list {
        flex: 1 1 auto;
        min-height: 0;
        overflow-y: auto;
        padding: 0.25rem 0;
    }
    .panel-item {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 0.5rem;
        width: 100%;
        text-align: left;
        background: none;
        border: none;
        padding: 0.45rem 0.7rem;
        font-family: ui-monospace, monospace;
        font-size: 0.82rem;
        color: var(--text-primary);
        cursor: pointer;
    }
    .panel-item:hover {
        background: var(--bg-hover);
    }
    .opt-label {
        flex: 1 1 auto;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }
    .panel-item-used .opt-label {
        color: var(--text-muted);
    }
    .usage-badge {
        flex: 0 0 auto;
        font-size: 0.7rem;
        font-weight: 600;
        color: var(--text-muted);
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: 999px;
        padding: 0.05rem 0.4rem;
    }
    .group-divider {
        padding: 0.4rem 0.7rem 0.2rem;
        margin-top: 0.25rem;
        border-top: 1px solid var(--border);
        font-size: 0.7rem;
        font-weight: 600;
        color: var(--text-muted);
        text-transform: uppercase;
        letter-spacing: 0.04em;
        background: var(--bg-secondary);
    }
    .empty {
        padding: 0.6rem 0.7rem;
        font-family: ui-monospace, monospace;
        font-size: 0.8rem;
        color: var(--text-muted);
        text-align: center;
    }
</style>
