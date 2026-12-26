<script lang="ts" module>
  import type { Snippet } from 'svelte';
  import type { HTMLInputAttributes } from 'svelte/elements';
  export type InputType = 'text' | 'email' | 'password' | 'number' | 'search' | 'url' | 'tel';
  export type InputAutocomplete = HTMLInputAttributes['autocomplete'];
</script>

<script lang="ts">
  import { m } from '$lib/i18n';
  import FieldHint from './FieldHint.svelte';

  interface Props {
    type?: InputType;
    value?: string;
    placeholder?: string;
    label?: string;
    ariaLabel?: string;
    /** id текста на странице, который скринридер читает вместе с полем. */
    describedBy?: string;
    hint?: string;
    /** Пояснение за значком «?» у подписи (как в интерфейсе роутера). */
    help?: string;
    error?: string;
    disabled?: boolean;
    required?: boolean;
    readonly?: boolean;
    autocomplete?: InputAutocomplete;
    name?: string;
    id?: string;
    /** Нижняя граница для type="number" (проксируется в input). */
    min?: string;
    /** Верхняя граница для type="number" (проксируется в input). */
    max?: string;
    /** Шаг для type="number" (проксируется в input). */
    step?: string;
    /** Клавиатура на телефоне, когда `type` её не задаёт: число без стрелок — text + numeric. */
    inputmode?: 'numeric';
    /** Проверка орфографии браузером (проксируется в input); для адресов и доменов — false. */
    spellcheck?: boolean;
    maxlength?: number;
    /** Несколько строк: столько видно сразу, поле можно растянуть. `type`, `prefix` и `suffix` тогда не действуют. */
    rows?: number;
    /** Фокус сюда при открытии окна Modal. */
    autofocus?: boolean;
    prefix?: Snippet;
    suffix?: Snippet;
    fullWidth?: boolean;
    onchange?: (v: string) => void;
    oninput?: (v: string) => void;
    onblur?: () => void;
  }

  let {
    type = 'text',
    value = $bindable(''),
    placeholder,
    label,
    ariaLabel,
    describedBy,
    hint,
    help,
    error,
    disabled = false,
    required = false,
    readonly = false,
    autocomplete,
    name,
    id,
    min,
    max,
    step,
    inputmode,
    spellcheck,
    maxlength,
    rows,
    autofocus = false,
    prefix,
    suffix,
    fullWidth = false,
    onchange,
    oninput,
    onblur,
  }: Props = $props();

  const fallbackId = `input-${Math.random().toString(36).slice(2, 8)}`;
  const fieldId = $derived(id ?? fallbackId);
  const describedByIds = $derived([describedBy, (error || hint) && `${fieldId}-hint`].filter(Boolean).join(' ') || undefined);

  // Значение переносится из DOM руками, а не `bind:value`: при type="number"
  // Svelte коэрцил бы его в число и отдавал число переменной, объявленной
  // строкой (`.trim()` на такой переменной падает). Наружу поле отдаёт СТРОКУ
  // при любом типе.
  function handleInput(e: Event) {
    const el = e.currentTarget as HTMLInputElement | HTMLTextAreaElement;
    value = el.value;
    oninput?.(value);
    // Только при bind:value: родитель мог поправить привязанное значение в
    // oninput (зажать в пределы); если оно совпало с прежним, Svelte DOM не
    // тронет — показываем сами. При одностороннем `value` prop уже равен
    // введённому, и отвергнутый родителем ввод в поле останется.
    if (el.value !== value) el.value = value;
  }

  function handleChange(e: Event) {
    value = (e.currentTarget as HTMLInputElement | HTMLTextAreaElement).value;
    onchange?.(value);
  }
</script>

<div class="field" class:full-width={fullWidth} class:has-error={!!error} class:labelled={!!label} class:is-disabled={disabled}>
  <div class="control">
    {#if label}
      <span class="field-label">
        <label for={fieldId} class="field-caption" title={label}>{label}{#if required}<span class="required">*</span>{/if}</label>
        {#if help}<FieldHint text={help} ariaLabel={m.ui_field_help_aria({ label })} />{/if}
      </span>
    {/if}
    {#if rows}
      <!-- Рамка — на обёртке: прокрученный текст не доходит до подписи на ней. -->
      <div class="input-control lines">
        <!-- svelte-ignore a11y_autofocus -->
        <textarea
          id={fieldId}
          {rows}
          {placeholder}
          {disabled}
          {required}
          {readonly}
          {autocomplete}
          aria-label={ariaLabel}
          aria-describedby={describedByIds}
          aria-invalid={error ? true : undefined}
          {name}
          {spellcheck}
          {maxlength}
          {autofocus}
          {value}
          oninput={handleInput}
          onchange={handleChange}
          {onblur}
        ></textarea>
      </div>
    {:else}
      {#if prefix}<span class="affix prefix">{@render prefix()}</span>{/if}
      <!-- svelte-ignore a11y_autofocus -->
      <input
        id={fieldId}
        {type}
        {placeholder}
        {disabled}
        {required}
        {readonly}
        {autocomplete}
        aria-label={ariaLabel}
        aria-describedby={describedByIds}
        aria-invalid={error ? true : undefined}
        {name}
        {min}
        {max}
        {step}
        {inputmode}
        {spellcheck}
        {maxlength}
        {autofocus}
        {value}
        oninput={handleInput}
        onchange={handleChange}
        {onblur}
        class="input-control"
        class:has-prefix={!!prefix}
        class:has-suffix={!!suffix}
      />
      {#if suffix}<span class="affix suffix">{@render suffix()}</span>{/if}
    {/if}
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

  /* Поле как в интерфейсе роутера (диалоги «Connection Settings»): белое,
     рамка 1px, радиус 3px, высота 40px, подпись на верхней рамке. */
  .input-control {
    width: 100%;
    box-sizing: border-box;
    height: 40px;
    background: var(--ndwu-color-gray-0);
    border: 1px solid var(--ndwu-color-gray-20);
    border-radius: var(--radius-xs);
    color: var(--ndwu-color-gray-80);
    font: inherit;
    font-size: 14px;
    padding: 0 12px;
    line-height: 20px;
    transition: border-color var(--t-fast) ease;
  }

  .input-control.lines {
    height: auto;
    padding: 0;
  }

  .lines textarea {
    display: block;
    width: 100%;
    box-sizing: border-box;
    /* Отступ сверху — рамкой: поля прокручиваются вместе с текстом. */
    border: solid transparent;
    border-width: 10px 0 0;
    border-radius: 0;
    padding: 0 12px 10px;
    background: none;
    color: inherit;
    font: inherit;
    line-height: inherit;
    outline: none;
    resize: vertical;
  }

  .input-control::placeholder, .lines textarea::placeholder {
    color: var(--ndwu-color-gray-40);
  }

  .field:not(.is-disabled) .input-control:hover:not(:focus-within) {
    border-color: var(--ndwu-color-brand-30);
  }

  .input-control:focus-within {
    outline: none;
    border-color: var(--ndwu-color-brand-50);
  }

  .is-disabled .input-control {
    opacity: 0.5;
    cursor: not-allowed;
  }

  .has-error .input-control {
    border-color: var(--ndwu-color-red-40);
  }

  .input-control.has-prefix { padding-left: 2rem; border-top-left-radius: 0; border-bottom-left-radius: 0; }
  .input-control.has-suffix { padding-right: 2rem; border-top-right-radius: 0; border-bottom-right-radius: 0; }

  .affix {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    padding: 0 0.5rem;
    background: var(--color-bg-tertiary);
    border: 1px solid var(--color-border);
    color: var(--color-text-muted);
    font-size: 13px;
  }

  .prefix {
    border-right: none;
    border-radius: var(--radius-sm) 0 0 var(--radius-sm);
  }

  .suffix {
    border-left: none;
    border-radius: 0 var(--radius-sm) var(--radius-sm) 0;
  }

  .hint {
    font-size: 12px;
    color: var(--color-text-muted);
  }
  .hint-error {
    color: var(--ndwu-color-red-40);
  }
</style>
