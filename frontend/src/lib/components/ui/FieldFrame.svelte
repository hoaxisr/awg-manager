<script lang="ts">
  import type { Snippet } from 'svelte';
  import { m } from '$lib/i18n';
  import FieldHint from './FieldHint.svelte';

  interface Props {
    fieldId: string;
    label?: string;
    hint?: string;
    help?: string;
    error?: string;
    disabled: boolean;
    required: boolean;
    fullWidth: boolean;
    /** Само поле. Класс field-box даёт ему вид и состояния; раскладка внутри — у вызывающего. */
    children: Snippet;
  }

  let { fieldId, label, hint, help, error, disabled, required, fullWidth, children }: Props = $props();
</script>

<div class="field" class:full-width={fullWidth} class:has-error={!!error} class:labelled={!!label} class:is-disabled={disabled}>
  <div class="control">
    {#if label}
      <span class="field-label">
        <label for={fieldId} class="field-caption" title={label}>{label}{#if required}<span class="required">*</span>{/if}</label>
        {#if help}<FieldHint text={help} ariaLabel={m.ui_field_help_aria({ label })} />{/if}
      </span>
    {/if}
    {@render children()}
  </div>
  {#if error}
    <span class="hint hint-error" id="{fieldId}-hint">{error}</span>
  {:else if hint}
    <span class="hint" id="{fieldId}-hint">{hint}</span>
  {/if}
</div>

<style>
  .field {
    display: flex;
    flex-direction: column;
    gap: 0.25rem;
  }
  .field.full-width { width: 100%; }
  /* Подпись выступает над рамкой (с «?» — на ~9px): место под неё резервирует
     само поле, иначе она налезает на то, что стоит выше. */
  .field.labelled { padding-top: 9px; }

  /* ndw: field-frame/ndwu-form-field.component.scss — плавающая подпись на рамке (floating label, gray-50) */
  .field-label {
    position: absolute;
    display: inline-flex;
    align-items: center;
    top: 0;
    left: 10px;
    z-index: 1;
    transform: translateY(-50%);
    padding: 0 2px;
    max-width: calc(100% - 20px);
    /* Над рамкой плашка прозрачна (видна поверхность, на которой стоит поле,
       какой бы она ни была), ниже — фон поля: он и скрывает линию рамки. */
    background: linear-gradient(transparent 50%, var(--ndwu-color-gray-0) 50%);
    color: var(--ndwu-color-gray-50);
    font-size: 11px;
    line-height: 1;
    pointer-events: none;
  }
  .is-disabled .field-label { opacity: 0.5; }

  /* <label> внутри плашки: глобальный стиль label (block, отступ, свой
     размер) здесь не нужен — подпись берёт вид у .field-label. */
  .field-caption {
    min-width: 0;
    /* Строка в 1em обрезает хвосты «р», «у»: поле расширяет рамку отсечения,
       равный отрицательный отступ оставляет подпись на месте. */
    padding-block: 3px;
    margin: -3px 0;
    font: inherit;
    color: inherit;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  /* Плашка подписи не ловит клики (их получает поле), а «?» — ловит. */
  .field-label :global(.param-help) {
    pointer-events: auto;
    flex-shrink: 0;
  }
  /* Зона нажатия «?» растёт только вверх и вбок: ниже — само поле. */
  .field-label :global(.hit-area::after) { bottom: 0; }

  .required {
    color: var(--ndwu-color-red-40);
    margin-left: 0.25rem;
  }

  .control {
    position: relative;
    display: flex;
    align-items: stretch;
  }

  /* Вид поля как в интерфейсе роутера (диалоги «Connection Settings»): белое,
     рамка 1px, радиус 3px, высота 40px. Правила глобальные — поле рисует
     вызывающий; вес и порядок важны: фокус input из styles/base.css перебивает ошибку,
     наведение перебивает всё. Фон не анимируется: при смене темы поле на
     мгновение осталось бы светлым. */
  :global(.field-box.field-box) {
    width: 100%;
    box-sizing: border-box;
    height: 40px;
    background: var(--ndwu-color-gray-0);
    border: 1px solid var(--ndwu-color-gray-20);
    border-radius: var(--radius-xs);
    color: var(--ndwu-color-gray-80);
    font: inherit;
    font-size: 14px;
    line-height: 20px;
    transition: border-color var(--t-fast) ease;
  }
  :global(.field:not(.is-disabled) .field-box:hover:not(input:focus, .lines:focus-within, .open, button:disabled)) {
    border-color: var(--ndwu-color-brand-30);
  }
  :global(input.field-box:focus), :global(button.field-box:focus-visible), :global(.field-box.lines:focus-within), :global(.field-box.field-box.open) {
    outline: none;
    border-color: var(--ndwu-color-brand-50);
  }
  :global(.field.is-disabled .field-box), :global(button.field-box:disabled) {
    opacity: 0.5;
    cursor: not-allowed;
  }
  :global(.field.has-error .field-box) {
    border-color: var(--ndwu-color-red-40);
  }

  .hint {
    font-size: 12px;
    color: var(--color-text-muted);
  }
  .hint-error {
    color: var(--ndwu-color-red-40);
  }
</style>
