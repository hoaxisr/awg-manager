<script module lang="ts">
    // Стек открытых модалок в порядке открытия: последняя — верхняя.
    // Нужен потому, что слушатель Esc висит на window вне `{#if open}`
    // и событие приходит КАЖДОЙ смонтированной модалке разом: без стека
    // Esc поверх пикера закрывал бы и пикер, и мастер под ним.
    const openStack: symbol[] = [];

    // Последний Esc, который уже обработала какая-то модалка. Доверенное
    // событие Svelte флашит СИНХРОННО, прямо внутри диспатча: подтверждение,
    // поднятое верхней модалкой, успевает смонтироваться и само стать верхним
    // раньше, чем событие дойдёт до его window-слушателя, — и закрывает себя
    // тем же нажатием (F426). Пометка события обрывает эту цепочку.
    let handledEscape: Event | null = null;
</script>

<script lang="ts">
    import { m } from '$lib/i18n';
    import { tick, type Snippet } from 'svelte';
    import ConfirmModal from './ConfirmModal.svelte';

    interface Props {
        open: boolean;
        title: string;
        /** Абзац под заголовком, как в диалогах роутера. */
        description?: string;
        /**
         * `editor` — окно-редактор в стиле роутера: крупный заголовок (24px, 700),
         * кнопки слева внизу, на телефоне (≤760px) — на весь экран.
         */
        variant?: 'default' | 'editor';
        size?: 'sm' | 'md' | 'lg' | 'xl' | 'wide';
        width?: string;
        allowMaximize?: boolean;
        resizable?: boolean;
        /** When `fill`, body does not scroll — children manage their own scroll regions. */
        bodyLayout?: 'default' | 'fill';
        onclose: () => void;
        /** Omitted = no body: the section is skipped so it can't leave an empty padded strip. */
        children?: Snippet;
        actions?: Snippet;
        /**
         * Close the modal when the user clicks the dimmed backdrop.
         * Disable for forms with unsaved input where an accidental
         * outside click would lose state — pair with an explicit
         * cancel button + Esc handling (Esc stays enabled regardless).
         */
        closeOnBackdrop?: boolean;
        /**
         * Returns true if the embedded form has unsaved user input. When provided
         * and returns true, the backdrop click, Esc keypress, and the close-X button
         * show a ConfirmModal before invoking onclose. The explicit footer Cancel
         * button is sacred — it bypasses this and calls onclose directly, treating
         * the click as the user's deliberate discard gesture.
         */
        hasUnsavedChanges?: () => boolean;
        /**
         * Explicit body min-height (CSS length). The default body is
         * `flex:1; min-height:0`, which lets it collapse to ~padding height when
         * its content streams in AFTER open (e.g. the switch-progress step list).
         * Set this to pin a minimum so such content can't be clipped to a strip.
         */
        bodyMinHeight?: string;
    }

    let {
        open = $bindable(false),
        title,
        description,
        variant = 'default',
        size = 'md',
        width,
        bodyLayout = 'default',
        onclose,
        children,
        actions,
        closeOnBackdrop = true,
        hasUnsavedChanges,
        bodyMinHeight,
    }: Props = $props();

    const sizeClasses = {
        sm: 'max-w-sm',
        md: 'max-w-md',
        lg: 'max-w-lg',
        xl: 'max-w-xl',
        wide: 'max-w-wide',
    };

    function attemptClose() {
        let dirty = false;
        try {
            dirty = hasUnsavedChanges?.() === true;
        } catch {
            // Treat thrown check as clean — better to let the user out than trap
            // them in a modal whose dirty detector is broken.
            dirty = false;
        }
        if (dirty) {
            confirmOpen = true;
        } else {
            onclose();
        }
    }

    function handleKeydown(e: KeyboardEvent) {
        if (e.key === 'Escape') {
            if (handledEscape === e) return; // этот Esc уже обработан
            if (openStack[openStack.length - 1] !== instanceId) return; // не верхняя
            if (confirmOpen) return; // ConfirmModal owns Esc while open
            handledEscape = e;
            attemptClose();
        }
    }

    // Tracks whether the current pointer gesture started on the backdrop.
    // Without this, a drag that begins inside .modal-card (text selection,
    // slider, etc.) and releases on the dimmed area would close the modal
    // — a classic accidental-dismiss bug. We require BOTH pointerdown and
    // click to land on the backdrop element itself.
    let backdropEl: HTMLElement | null = $state(null);
    let pointerDownOnBackdrop = false;
    let confirmOpen = $state(false);

    $effect(() => {
        if (!open) confirmOpen = false;
    });

    // Снятие со стека — в teardown эффекта, поэтому размонтирование открытой
    // модалки (её вырезали из разметки) учитывается наравне с закрытием.
    const instanceId = Symbol('modal');
    // Свой id заголовка у каждого окна: с общим id окно поверх другого
    // получало бы имя нижнего (aria-labelledby берёт первый в документе).
    const titleId = `modal-title-${Math.random().toString(36).slice(2, 8)}`;
    $effect(() => {
        if (!open) return;
        openStack.push(instanceId);
        return () => {
            const i = openStack.indexOf(instanceId);
            if (i !== -1) openStack.splice(i, 1);
        };
    });

    // Кто был в фокусе до открытия. Запоминается до отрисовки окна: поле внутри
    // может забрать фокус сразу.
    let opener: Element | null = null;
    $effect.pre(() => {
        if (open) opener = document.activeElement;
    });

    // Фокус — в окно: иначе клавиши уходят в то, что под ним. Сначала `autofocus`:
    // сам Svelte ставит по нему фокус, только если он ни на чём не стоял. Без него —
    // карточка, а не подложка: та по Enter и пробелу закрывает окно.
    function holdFocus(card: HTMLElement) {
        const back = opener;
        void tick().then(() => {
            if (card.contains(document.activeElement)) return;
            (card.querySelector<HTMLElement>('[autofocus]') ?? card).focus({ preventScroll: true });
        });
        return {
            destroy() {
                // После всех окон, закрытых разом: верхнее ещё держит фокус. Уже уведённый не отбираем
                // и под окно, которое ещё открыто, не уводим.
                void tick().then(() => {
                    if (document.activeElement !== document.body || !(back instanceof HTMLElement)) return;
                    if (openStack.length === 0 || back.closest('.modal-card')) back.focus({ preventScroll: true });
                });
            },
        };
    }

    function handleBackdropPointerDown(e: PointerEvent) {
        pointerDownOnBackdrop = e.target === backdropEl;
    }

    function handleBackdropClick(e: MouseEvent) {
        if (!closeOnBackdrop) return;
        if (confirmOpen) return; // ConfirmModal owns dismissal while open
        if (e.target !== backdropEl) return;
        if (!pointerDownOnBackdrop) return;
        pointerDownOnBackdrop = false;
        attemptClose();
    }

    function handleBackdropKeydown(e: KeyboardEvent) {
        if (!closeOnBackdrop) return;
        if (confirmOpen) return;
        if (e.target !== backdropEl) return;
        if (e.key !== 'Enter' && e.key !== ' ') return;
        e.preventDefault();
        attemptClose();
    }

    // Portal action: moves the backdrop to <body> so it escapes any
    // ancestor stacking context (e.g. position: sticky, transform, filter).
    // Without this, an ancestor with z-index: auto becomes the cap of our
    // z-index: 200 backdrop, letting later siblings paint on top of it.
    function portal(node: HTMLElement) {
        document.body.appendChild(node);
        return {
            destroy() {
                if (node.parentNode) node.parentNode.removeChild(node);
            },
        };
    }
</script>

<svelte:window onkeydown={handleKeydown} />

{#if open}
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <!-- svelte-ignore a11y_click_events_have_key_events -->
    <div
        bind:this={backdropEl}
        use:portal
        class="modal-backdrop"
        class:modal-editor-backdrop={variant === 'editor'}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        tabindex="-1"
        onpointerdown={handleBackdropPointerDown}
        onclick={handleBackdropClick}
        onkeydown={handleBackdropKeydown}
    >
        <div
            class="modal-card {sizeClasses[size]}"
            class:modal-editor={variant === 'editor'}
            style:max-width={width ? `min(${width}, calc(100vw - 2rem))` : undefined}
            role="document"
            tabindex="-1"
            use:holdFocus
        >
            <header class="modal-header">
                <div class="modal-heading">
                    <h3 id={titleId}>{title}</h3>
                    {#if description}<p class="modal-desc">{description}</p>{/if}
                </div>
                <button
                    class="modal-close"
                    onclick={attemptClose}
                    aria-label={m.common_close()}
                >
                    <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="currentColor">
                        <path fill-rule="evenodd" d="M4.293 4.293a1 1 0 011.414 0L10 8.586l4.293-4.293a1 1 0 111.414 1.414L11.414 10l4.293 4.293a1 1 0 01-1.414 1.414L10 11.414l-4.293 4.293a1 1 0 01-1.414-1.414L8.586 10 4.293 5.707a1 1 0 010-1.414z" clip-rule="evenodd" />
                    </svg>
                </button>
            </header>

            {#if children}
                <section
                    class="modal-body"
                    class:modal-body-fill={bodyLayout === 'fill'}
                    style={bodyMinHeight ? `min-height: ${bodyMinHeight}` : undefined}
                >
                    {@render children()}
                </section>
            {/if}

            {#if actions}
                <footer class="modal-footer">
                    {@render actions()}
                </footer>
            {/if}
        </div>
    </div>
{/if}

<!-- Вне блока окна: подложку portal уносит в body, а Svelte, закрывая блок из нескольких узлов,
     удаляет всё от первого до последнего — и вместе с подложкой то, что стоит в body после неё. -->
{#if hasUnsavedChanges}
    <ConfirmModal
        open={confirmOpen}
        title={m.ui_modal_discard_title()}
        message={m.ui_modal_discard_message()}
        confirmLabel={m.common_close()}
        cancelLabel={m.routing_page_stay()}
        variant="danger"
        onConfirm={() => { confirmOpen = false; onclose(); }}
        onClose={() => { confirmOpen = false; }}
    />
{/if}

<style>
    .modal-backdrop {
        position: fixed;
        inset: 0;
        z-index: var(--z-modal);
        display: flex;
        align-items: center;
        justify-content: center;
        padding: 1rem;
        background: rgb(0 0 0 / 40%); /* ndw: modal/dialog/ndwu-dialog-container.tokens.scss */
        overflow-y: auto;
        cursor: pointer;
    }

    .modal-card {
        background: var(--bg-secondary);
        border: 1px solid var(--border);
        border-radius: var(--radius);
        width: 100%;
        cursor: auto;
        /* min-width: 0 + box-sizing keeps the card from being inflated
           past its size-class max-width by an intrinsic min-content child
           (long URL placeholder, monospace text without break-points). */
        min-width: 0;
        box-sizing: border-box;
        /* 100vh on mobile includes hidden browser chrome (address bar,
           toolbar) so the card overflows the visible area. dvh (dynamic
           viewport height) tracks the actual visible space. Fallback to
           vh for older browsers that don't support dvh. */
        max-height: calc(100vh - 2rem);
        max-height: calc(100dvh - 2rem);
        display: flex;
        flex-direction: column;
        /* В фокусе бывает только программно, при открытии. */
        outline: none;
    }

    /* Each size class caps at its target width but never exceeds the
       visible viewport (minus backdrop padding). */
    .max-w-sm { max-width: min(24rem, calc(100vw - 2rem)); }
    .max-w-md { max-width: min(32rem, calc(100vw - 2rem)); }
    .max-w-lg { max-width: min(40rem, calc(100vw - 2rem)); }
    .max-w-xl { max-width: min(48rem, calc(100vw - 2rem)); }
    .max-w-wide { max-width: min(960px, calc(100vw - 2rem)); }

    .modal-body-fill {
        overflow: hidden;
        display: flex;
        flex-direction: column;
        padding: 0 8px;
        min-height: 0;
    }

    .modal-header {
        display: flex;
        align-items: center;
        justify-content: space-between;
        padding: 24px 24px 16px; /* ndw: dialog-padding 32/24, modal-header-margin-bottom 16; разделителя у кита нет */
    }

    .modal-header h3 {
        font-size: 20px; /* ndw: typography.scss — H3 (мобильный) */
        font-weight: 500;
    }

    .modal-heading {
        min-width: 0;
    }

    .modal-desc {
        margin: 8px 0 0;
        font-size: 14px;
        line-height: 1.5;
        color: var(--text-secondary);
    }

    /* Окно-редактор как диалоги роутера: крупный заголовок, описание под ним. */
    .modal-editor .modal-header {
        align-items: flex-start;
        padding: 32px 32px 20px;
    }

    .modal-editor .modal-header h3 {
        font-size: 24px;
        font-weight: 700;
        line-height: 1.25;
    }

    .modal-editor .modal-body {
        padding: 6px 32px 16px;
    }

    .modal-editor .modal-footer {
        justify-content: flex-start;
        padding: 8px 32px 32px;
    }

    .modal-close {
        display: flex;
        align-items: center;
        justify-content: center;
        padding: 0.375rem;
        border: none;
        border-radius: var(--radius-sm);
        background: transparent;
        color: var(--text-secondary);
        cursor: pointer;
        flex-shrink: 0;
        transition: color 0.15s ease, background 0.15s ease;
    }

    .modal-close:hover {
        color: var(--text-primary);
        background: var(--bg-hover);
    }

    .modal-close svg {
        width: 1.25rem;
        height: 1.25rem;
    }

    .modal-body {
        padding: 0 24px 16px;
        overflow-y: auto;
        overflow-x: hidden;
        flex: 1;
        min-height: 0;
        min-width: 0;
    }

    /* Defensive: ensure form controls inside any modal never push the body
       wider than the card. Inputs/textareas/selects with width:100% +
       box-sizing:border-box should already fit, but min-width:auto on grid
       items can leak intrinsic widths through. */
    .modal-body :global(input),
    .modal-body :global(textarea),
    .modal-body :global(select) {
        max-width: 100%;
        min-width: 0;
        box-sizing: border-box;
    }

    .modal-footer {
        display: flex;
        justify-content: flex-end;
        gap: 0.5rem;
        padding: 8px 24px 24px; /* ndw: modal-footer-gap 8, margin-top 24 */
    }

    /* Редактор на телефоне — на весь экран. !important перебивает инлайновую
       ширину из пропа width. */
    @media (max-width: 760px) {
        .modal-backdrop.modal-editor-backdrop {
            padding: 0;
        }
        .modal-card.modal-editor {
            max-width: none !important;
            height: 100dvh;
            max-height: 100dvh;
            border: 0;
            border-radius: 0;
        }
        .modal-editor .modal-header {
            padding: 20px 16px 12px;
        }
        .modal-editor .modal-body {
            padding: 4px 16px 12px;
        }
        .modal-editor .modal-footer {
            padding: 8px 16px 16px;
        }
    }

    @media (max-width: 640px) {
        .modal-footer {
            justify-content: stretch;
            align-items: stretch;
        }

        .modal-footer :global(button),
        .modal-footer :global(a),
        .modal-footer :global(.btn) {
            flex: 1 1 0;
            min-width: 0;
            width: 100%;
        }
    }
</style>
