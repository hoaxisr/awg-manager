<script lang="ts" module>
  import type { Snippet } from 'svelte';

  export interface DropdownOption<T extends string = string> {
    value: T;
    label: string;
    description?: string;
    disabled?: boolean;
    icon?: Snippet;
    group?: string;
  }
</script>

<script lang="ts" generics="T extends string = string">
  import { m } from '$lib/i18n';
  import { ChevronDown } from 'lucide-svelte';
  import FieldFrame from './FieldFrame.svelte';
  import DropdownPanel from './DropdownPanel.svelte';
  import { Listbox } from './dropdown.svelte';

  interface Props {
    value?: T;
    options: DropdownOption<T>[];
    placeholder?: string;
    label?: string;
    hint?: string;
    /** Пояснение за значком «?» у подписи (как в интерфейсе роутера). */
    help?: string;
    error?: string;
    disabled?: boolean;
    required?: boolean;
    name?: string;
    id?: string;
    fullWidth?: boolean;
    /** Имя для скринридера, когда видимой подписи нет; к нему добавляется выбранное. */
    ariaLabel?: string;
    /** Без рамки, цветом ссылки: выбор внутри строки таблицы. */
    plain?: boolean;
    /** Действие вместо выбранного: «Сменить» рядом со значением. */
    actionLabel?: string;
    /** Фокус сюда при открытии окна Modal или SideDrawer. */
    autofocus?: boolean;
    /** Выбор меняет родитель; вместе с bind:value не используется. */
    onchange?: (v: T) => void;
  }

  let {
    value = $bindable('' as T),
    options,
    placeholder,
    label,
    hint,
    help,
    error,
    disabled = false,
    required = false,
    name,
    id,
    fullWidth = false,
    ariaLabel,
    plain = false,
    actionLabel,
    autofocus = false,
    onchange,
  }: Props = $props();

  const fallbackId = `dropdown-${Math.random().toString(36).slice(2, 8)}`;
  const fieldId = $derived(id ?? fallbackId);
  const placeholderText = $derived(placeholder ?? m.ui_dropdown_placeholder());
  const selectedOption = $derived(options.find((o) => o.value === value));

  const list = new Listbox<T>({
    options: () => options,
    value: () => value,
    disabled: () => disabled,
    plain: () => plain,
    // С onchange список показывает источник (value у родителя): своя копия
    // после отказа сохранения разошлась бы с ним, и вернуть её было бы нечему.
    // Без onchange — двусторонняя привязка bind:value.
    select: (v) => {
      if (onchange) onchange(v);
      else value = v;
    },
  });
</script>

<FieldFrame {fieldId} {label} {hint} {help} {error} {disabled} {required} {fullWidth}>
    <!-- svelte-ignore a11y_autofocus -->
    <button
      bind:this={list.triggerEl}
      id={fieldId}
      type="button"
      class="trigger"
      class:open={list.open}
      class:plain
      aria-label={ariaLabel ? `${ariaLabel}: ${selectedOption?.label ?? placeholderText}` : undefined}
      aria-haspopup="listbox"
      aria-expanded={list.open}
      aria-controls="{fieldId}-listbox"
      aria-describedby={error || hint ? `${fieldId}-hint` : undefined}
      {disabled}
      {autofocus}
      onclick={list.toggle}
      onkeydown={list.triggerKey}
    >
      <span class="trigger-content">
        {#if actionLabel}
          <span class="trigger-label">{actionLabel}</span>
        {:else if selectedOption}
          {#if selectedOption.icon}
            <span class="trigger-icon">{@render selectedOption.icon()}</span>
          {/if}
          <span class="trigger-label">{selectedOption.label}</span>
        {:else}
          <span class="trigger-placeholder">{placeholderText}</span>
        {/if}
      </span>
      <span class="chevron" class:rotated={list.open} aria-hidden="true">
        <ChevronDown size={16} />
      </span>
    </button>

    {#if name}
      <input type="hidden" {name} {value} />
    {/if}

    {#if list.open}
      <DropdownPanel {list} id="{fieldId}-listbox" {options} {value} ariaLabel={label ?? ariaLabel ?? placeholderText} />
    {/if}
</FieldFrame>

<style>
  /* Поле как в интерфейсе роутера: белое, рамка 1px, радиус 3px, высота 40px. */
  .trigger {
    width: 100%;
    box-sizing: border-box;
    height: 40px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 0.5rem;
    background: var(--ndwu-color-gray-0);
    border: 1px solid var(--ndwu-color-gray-20);
    border-radius: var(--radius-xs);
    color: var(--ndwu-color-gray-80);
    font: inherit;
    font-size: 14px;
    padding: 0 10px 0 12px;
    line-height: 20px;
    cursor: pointer;
    text-align: left;
    /* Как у Input: анимируется только рамка. Фон не анимируется — иначе при
       смене темы поле на мгновение остаётся светлым. */
    transition: border-color var(--t-fast) ease;
  }

  .trigger.plain {
    height: 24px;
    justify-content: flex-start;
    padding: 0;
    border: 0;
    background: none;
    color: var(--color-accent);
  }
  .trigger.plain .trigger-content { flex: 0 1 auto; }
  .trigger.plain .chevron { color: inherit; }
  .trigger.plain:focus-visible { outline: 2px solid var(--color-accent); outline-offset: 2px; }
  /* Палец: мельче 40 px промахивается. */
  @media (pointer: coarse) {
    .trigger.plain { height: 40px; }
  }

  .trigger:hover:not(:disabled):not(.open):not(.plain) {
    border-color: var(--ndwu-color-brand-30);
  }

  .trigger:focus-visible,
  .trigger.open {
    outline: none;
    border-color: var(--ndwu-color-brand-50);
  }

  .trigger:disabled {
    opacity: 0.5;
    cursor: not-allowed;
  }

  :global(.has-error) .trigger {
    border-color: var(--ndwu-color-red-40);
  }

  .trigger-content {
    display: inline-flex;
    align-items: center;
    gap: 0.5rem;
    min-width: 0;
    flex: 1;
  }

  .trigger-icon {
    display: inline-flex;
    color: var(--color-text-muted);
    flex-shrink: 0;
  }

  .trigger-label {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .trigger-placeholder {
    color: var(--ndwu-color-gray-40);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .chevron {
    display: inline-flex;
    color: var(--color-text-muted);
    flex-shrink: 0;
    transition: transform var(--t-fast) ease;
  }
  .chevron.rotated {
    transform: rotate(180deg);
  }
</style>
