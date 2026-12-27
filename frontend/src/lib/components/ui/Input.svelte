<script lang="ts">
  import FieldFrame from './FieldFrame.svelte';
  import type { InputProps } from './input';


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
  }: InputProps = $props();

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

<FieldFrame {fieldId} {label} {hint} {help} {error} {disabled} {required} {fullWidth}>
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
</FieldFrame>

<style>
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

  :global(.field:not(.is-disabled)) .input-control:hover:not(:focus-within) {
    border-color: var(--ndwu-color-brand-30);
  }

  .input-control:focus-within {
    outline: none;
    border-color: var(--ndwu-color-brand-50);
  }

  :global(.is-disabled) .input-control {
    opacity: 0.5;
    cursor: not-allowed;
  }

  :global(.has-error) .input-control {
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
</style>
