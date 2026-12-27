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
    /** Само поле; его стили — у вызывающего, состояния рамки видны ему через :global(.has-error) и т. п. */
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
    margin: 0;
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

  .hint {
    font-size: 12px;
    color: var(--color-text-muted);
  }
  .hint-error {
    color: var(--ndwu-color-red-40);
  }
</style>
