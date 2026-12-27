<script lang="ts">
    import { m } from '$lib/i18n';
    import ConfirmModal from './ConfirmModal.svelte';
    import { portal } from './portal';
    import { ModalDismiss } from './modal-dismiss.svelte';
    import { sizeClasses, type ModalProps } from './modal';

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
    }: ModalProps = $props();

    // Свой id заголовка у каждого окна: с общим id окно поверх другого
    // получало бы имя нижнего (aria-labelledby берёт первый в документе).
    const titleId = `modal-title-${Math.random().toString(36).slice(2, 8)}`;

    const dismiss = new ModalDismiss({
        open: () => open,
        closeOnBackdrop: () => closeOnBackdrop,
        hasUnsavedChanges: () => hasUnsavedChanges,
        onclose: () => onclose,
    });
</script>

<svelte:window onkeydown={dismiss.keydown} />

{#if open}
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <!-- svelte-ignore a11y_click_events_have_key_events -->
    <div
        bind:this={dismiss.backdropEl}
        use:portal
        class="modal-backdrop"
        class:modal-editor-backdrop={variant === 'editor'}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        tabindex="-1"
        onpointerdown={dismiss.backdropPointerDown}
        onclick={dismiss.backdropClick}
        onkeydown={dismiss.backdropKeydown}
    >
        <div
            class="modal-card {sizeClasses[size]}"
            class:modal-editor={variant === 'editor'}
            style:max-width={width ? `min(${width}, calc(100vw - 2rem))` : undefined}
            role="document"
            tabindex="-1"
            use:dismiss.windowFocus
        >
            <header class="modal-header">
                <div class="modal-heading">
                    <h3 id={titleId}>{title}</h3>
                    {#if description}<p class="modal-desc">{description}</p>{/if}
                </div>
                <button
                    class="modal-close"
                    onclick={dismiss.attemptClose}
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
        open={dismiss.confirmOpen}
        title={m.ui_modal_discard_title()}
        message={m.ui_modal_discard_message()}
        confirmLabel={m.common_close()}
        cancelLabel={m.routing_page_stay()}
        variant="danger"
        onConfirm={() => { dismiss.confirmOpen = false; onclose(); }}
        onClose={() => { dismiss.confirmOpen = false; }}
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
