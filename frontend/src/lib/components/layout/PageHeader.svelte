<script lang="ts">
    import { onMount, type Snippet } from 'svelte';
    import { page } from '$app/stores';
    import { BackLink } from '$lib/components/ui';
    import { locale } from '$lib/i18n';
    import { modules } from '$lib/stores/modules';
    import { NAV_SECTIONS, buildMenu, navTitle } from './navMenu';

    interface Props {
        /** Только у страниц вне меню: у остальных заголовок — название пункта. */
        title?: string;
        description?: string;
        actions?: Snippet;
        /** Значки перед заголовком. */
        lead?: Snippet;
        backTo?: string;
        /** Другой вид на той же странице: при открытии фокус — на заголовке, чтобы диктор его прочёл. */
        autofocus?: boolean;
    }

    let { title, description, actions, lead, backTo, autofocus = false }: Props = $props();

    let h1 = $state<HTMLHeadingElement>();
    onMount(() => {
        if (!autofocus || !h1) return;
        h1.tabIndex = -1;
        h1.focus();
    });

    const heading = $derived(title ?? navTitle(buildMenu(NAV_SECTIONS, $modules.data ?? [], locale.current), $page.url));
</script>

<svelte:head>
    {#if title === undefined}<title>{heading} - AWG Manager</title>{/if}
</svelte:head>

<div class="page-header">
    <div class="header-left">
        {#if backTo}
            <BackLink href={backTo} />
        {/if}
        {#if lead}<div class="lead">{@render lead()}</div>{/if}
        <div class="heading">
            <!-- Название при значках — из данных: длинное обрезается, целиком оно в подсказке. -->
            <h1 bind:this={h1} class:clamp={lead} title={lead ? heading : undefined}>{heading}</h1>
            {#if description}
                <p class="description">{description}</p>
            {/if}
        </div>
    </div>

    {#if actions}
        <div class="actions">
            {@render actions()}
        </div>
    {/if}
</div>

<style>
    .page-header {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 1rem;
        margin-bottom: 1.5rem;
    }

    .header-left {
        display: flex;
        align-items: center;
        gap: 1rem;
        min-width: 0;
    }

    /* ndw: styles/typography.scss — H2 32/38, на узком экране 28/33 */
    .page-header h1 {
        font-size: 32px;
        line-height: 38px;
        font-weight: 400;
        color: var(--ndwu-color-gray-80);
        margin: 0;
        /* В фокусе бывает только программно. */
        outline: none;
    }

    /* До названия — 12px, а не общий промежуток. */
    .lead {
        display: flex;
        margin-right: calc(12px - 1rem);
    }

    /* Название правила бывает одним длинным словом. */
    .heading {
        min-width: 0;
        overflow-wrap: anywhere;
    }

    .page-header h1.clamp {
        display: -webkit-box;
        -webkit-box-orient: vertical;
        -webkit-line-clamp: 2;
        line-clamp: 2;
        overflow: hidden;
    }

    .description {
        color: var(--text-muted);
        font-size: 0.875rem;
        margin: 0.25rem 0 0;
    }

    .actions {
        display: flex;
        gap: 0.5rem;
        flex-shrink: 0;
    }

    /* On mobile, stack title above actions: long page titles (single
       unbreakable words like "Маршрутизация") + `flex-shrink: 0` on
       .actions otherwise force the row to overflow past the viewport.
       Body has `overflow-x: clip` (styles/base.css), so the overflow is
       silently clipped AND a `ghost`-variant Button (transparent
       background) ends up visually under the title text — user
       perceives the button as missing. Stacking vertically gives the
       actions their own row with full width, no overlap. Breakpoint
       mirrors the `.setting-row` / `.section-header` patterns already
       in styles/base.css. */
    @media (max-width: 768px) {
        .page-header h1 {
            font-size: 28px;
            line-height: 33px;
        }

        .page-header {
            flex-direction: column;
            align-items: stretch;
            gap: 0.75rem;
        }
        .actions {
            align-self: stretch;
            width: 100%;
            min-width: 0;
            flex-wrap: wrap;
            justify-content: flex-end;
        }
    }
</style>
