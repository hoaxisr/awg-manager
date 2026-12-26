<script lang="ts" module>
    export type ToggleSpinnerPosition = 'before' | 'overlay' | 'none';
</script>

<script lang="ts">
    import { m } from '$lib/i18n';
    import FieldHint from './FieldHint.svelte';

    interface Props {
        checked: boolean;
        onchange: (checked: boolean) => void;
        loading?: boolean;
        disabled?: boolean;
        label?: string;
        hint?: string;
        /** Пояснение за значком «?» после подписи (как в интерфейсе роутера); без подписи — сразу за переключателем. */
        help?: string;
        /** Accessible name for the checkbox input — for toggles without a visible label. */
        ariaLabel?: string;
        size?: 'sm' | 'md';
        /** Spinner slot relative to the slider track; `overlay` — на ручке, без отступа; `none` — без слота. */
        spinner?: ToggleSpinnerPosition;
        // controlled: parent owns the state. The toggle does NOT self-commit
        // the click — it reverts the DOM to `checked` and lets the parent
        // drive the value via onchange. Needed when onchange defers the change
        // (e.g. behind a confirm modal): on cancel the prop never changes, so
        // the toggle must not stay visually flipped. Default keeps the legacy
        // optimistic behaviour (and bind:checked support).
        controlled?: boolean;
    }

    let {
        checked = $bindable(),
        onchange,
        loading = false,
        disabled = false,
        label = '',
        hint = '',
        help = '',
        ariaLabel = '',
        size = 'md',
        spinner = 'before',
        controlled = false,
    }: Props = $props();

    // Видимая подпись лежит вне .toggle-container (она рядом с дорожкой, а не
    // внутри неё), поэтому связь с чекбоксом — через for/id: иначе клик по
    // тексту ничего не переключает, а у поля нет доступного имени.
    const fieldId = $props.id();

    function handleInput(event: Event) {
        const input = event.currentTarget as HTMLInputElement;
        if (loading || disabled) {
            // input нельзя отменить: пробел уже перекинул галочку, возвращаем.
            input.checked = checked;
            return;
        }
        const nextChecked = input.checked;
        if (controlled) {
            // Revert the browser's optimistic flip; the parent re-renders
            // `checked` only if it accepts the change.
            input.checked = checked;
            if (onchange) onchange(nextChecked);
            return;
        }
        checked = nextChecked;
        if (onchange) onchange(nextChecked);
    }
</script>

{#if label}
    <div class="toggle-group">
        <label
            class="toggle-container hit-area"
            class:loading
            class:sm={size === 'sm'}
        >
            <input type="checkbox" id={fieldId} checked={checked} {disabled} aria-label={ariaLabel || undefined} oninput={handleInput} />
            {#if spinner === 'overlay'}
                <span class="toggle-slider"></span>
                {#if loading}<span class="toggle-spinner-slot overlay" aria-hidden="true"><span class="toggle-spinner"></span></span>{/if}
            {:else if spinner === 'none'}
                <span class="toggle-slider"></span>
            {:else}
                <span class="toggle-spinner-slot" aria-hidden="true">
                    {#if loading}<span class="toggle-spinner"></span>{/if}
                </span>
                <span class="toggle-slider"></span>
            {/if}
        </label>
        <div class="toggle-text">
            <span class="toggle-label-row">
                <label class="toggle-label" for={fieldId}>{label}</label>
                {#if help}<FieldHint text={help} ariaLabel={m.ui_field_help_aria({ label })} />{/if}
            </span>
            {#if hint}
                <span class="toggle-hint">{hint}</span>
            {/if}
        </div>
    </div>
{:else}
    <label
        class="toggle-container hit-area"
        class:loading
        class:sm={size === 'sm'}
    >
        <input type="checkbox" checked={checked} {disabled} aria-label={ariaLabel || undefined} oninput={handleInput} />
        {#if spinner === 'overlay'}
            <span class="toggle-slider"></span>
            {#if loading}<span class="toggle-spinner-slot overlay" aria-hidden="true"><span class="toggle-spinner"></span></span>{/if}
        {:else if spinner === 'none'}
            <span class="toggle-slider"></span>
        {:else}
            <span class="toggle-spinner-slot" aria-hidden="true">
                {#if loading}<span class="toggle-spinner"></span>{/if}
            </span>
            <span class="toggle-slider"></span>
        {/if}
    </label>
    <!-- Без видимой подписи «?» стоит сразу за переключателем и называет его по ariaLabel. -->
    {#if help}<FieldHint text={help} ariaLabel={m.ui_field_help_aria({ label: ariaLabel })} />{/if}
{/if}

<style>
    .toggle-container {
        position: relative;
        display: inline-flex;
        align-items: center;
        gap: 8px;
        cursor: pointer;
        vertical-align: middle;
        margin-bottom: 0;
    }

    /* Reserved slot next to the slider — prevents layout jump between
       idle and loading. Empty in idle, spinner appears when loading. */
    .toggle-spinner-slot {
        width: 12px;
        height: 12px;
        display: inline-flex;
        align-items: center;
        justify-content: center;
        flex-shrink: 0;
    }

    /* Кольцо на ручке: 12 px внутри ручки 20 (sm — 16) при отступе 2. */
    .toggle-spinner-slot.overlay {
        position: absolute;
        top: 50%;
        left: 6px;
        transform: translateY(-50%);
    }

    .toggle-container.sm .toggle-spinner-slot.overlay {
        left: 4px;
    }

    .toggle-container input:checked ~ .toggle-spinner-slot.overlay {
        left: 26px;
    }

    .toggle-container.sm input:checked ~ .toggle-spinner-slot.overlay {
        left: 20px;
    }

    .toggle-container input {
        position: absolute;
        opacity: 0;
        width: 0;
        height: 0;
    }

    /* ndw: toggle/ndwu-toggle.tokens.scss, ndwu-toggle.component.scss — L 44×24 (ручка 20), S 36×20 (ручка 16), отступ 2 */
    .toggle-slider {
        position: relative;
        width: 44px;
        height: 24px;
        background: var(--ndwu-color-gray-30);
        border-radius: var(--radius-pill);
        transition: background 0.2s ease;
    }

    .toggle-slider::before {
        content: '';
        position: absolute;
        top: 2px;
        left: 2px;
        width: 20px;
        height: 20px;
        background: var(--ndwu-color-gray-0);
        border-radius: 50%;
        transition: transform 0.2s ease;
    }

    .toggle-container input:checked ~ .toggle-slider {
        background: var(--ndwu-color-brand-50);
    }

    .toggle-container input:checked ~ .toggle-slider::before {
        transform: translateX(20px);
    }

    .toggle-container:hover .toggle-slider {
        background: var(--ndwu-color-brand-20);
    }

    .toggle-container input:checked:hover ~ .toggle-slider {
        background: var(--ndwu-color-brand-60);
    }

    /* Small variant */
    .toggle-container.sm .toggle-slider {
        width: 36px;
        height: 20px;
    }

    .toggle-container.sm .toggle-slider::before {
        width: 16px;
        height: 16px;
    }

    .toggle-container.sm input:checked ~ .toggle-slider::before {
        transform: translateX(16px);
    }

    /* ===== Loading state ===== */

    .toggle-container.loading {
        pointer-events: none;
        opacity: 0.7;
    }

    .toggle-spinner {
        width: 12px;
        height: 12px;
        border: 2px solid var(--color-text-muted);
        border-top-color: var(--color-accent);
        border-radius: 50%;
        animation: spin 0.8s linear infinite;
    }

    /* Disabled */
    .toggle-container input:disabled ~ .toggle-slider {
        opacity: 0.5;
        cursor: not-allowed;
    }

    /* Group (when label is present) */
    .toggle-group {
        display: flex;
        align-items: center;
        gap: 10px;
    }

    .toggle-text {
        display: flex;
        flex-direction: column;
    }

    .toggle-label-row {
        display: flex;
        align-items: center;
    }

    .toggle-label {
        font-size: 14px;
        font-weight: 500;
        color: var(--color-text-primary);
        /* Подпись — <label for>, а глобальный стиль форм даёт label отступ
           снизу: гасим, как и у .toggle-container, иначе строка съезжает. */
        margin-bottom: 0;
    }

    .toggle-hint {
        text-wrap: pretty;
        font-size: 12px;
        color: var(--color-text-muted);
        line-height: 1.5;
        margin-top: 2px;
    }

    @keyframes spin {
        to {
            transform: rotate(360deg);
        }
    }
</style>
