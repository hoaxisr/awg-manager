<script lang="ts" generics="T extends string">
  import { m } from '$lib/i18n';
  import { Check } from 'lucide-svelte';
  import { portal } from './portal';
  import type { Listbox } from './listbox.svelte';
  import type { DropdownOption } from './Dropdown.svelte';

  interface Props {
    list: Listbox<T>;
    id: string;
    options: DropdownOption<T>[];
    value: T;
    ariaLabel: string;
  }

  let { list, id, options, value, ariaLabel }: Props = $props();
</script>

<div
  bind:this={list.panelEl}
  use:portal
  {id}
  role="listbox"
  class="dropdown-panel"
  class:menu-up={list.menuUp}
  tabindex="-1"
  aria-label={ariaLabel}
  style="top: {list.top}px; left: {list.left}px; width: {list.width}px;"
  onkeydown={list.panelKey}
>
  {#each options as opt, idx (opt.value)}
    {@const isSelected = opt.value === value}
    {@const isActive = idx === list.activeIndex}
    {@const showGroup = opt.group && (idx === 0 || options[idx - 1].group !== opt.group)}
    {#if showGroup}
      <div class="group-label" role="presentation">{opt.group}</div>
    {/if}
    <button
      type="button"
      class="option"
      class:selected={isSelected}
      class:active={isActive}
      class:in-group={!!opt.group}
      data-idx={idx}
      role="option"
      aria-selected={isSelected}
      disabled={opt.disabled}
      onmouseenter={() => (list.activeIndex = idx)}
      onclick={() => list.selectIndex(idx)}
    >
      {#if opt.icon}
        <span class="option-icon">{@render opt.icon()}</span>
      {/if}
      <span class="option-text">
        <span class="option-label">{opt.label}</span>
        {#if opt.description}
          <span class="option-desc">{opt.description}</span>
        {/if}
      </span>
      {#if isSelected}
        <span class="option-check" aria-hidden="true">
          <Check size={14} strokeWidth={2.5} />
        </span>
      {/if}
    </button>
  {/each}
  {#if options.length === 0}
    <div class="empty">{m.ui_dropdown_empty()}</div>
  {/if}
</div>

<style>
  /* Panel is portaled to <body> with position: fixed, so it escapes any
     ancestor overflow clipping (modal body, side drawer, etc). The
     --z-floating tier sits above Modal and SideDrawer — see styles/tokens.css. */
  :global(.dropdown-panel) {
    position: fixed;
    z-index: var(--z-floating);
    background: var(--color-bg-secondary);
    border: 1px solid var(--color-border);
    border-radius: var(--radius-sm);
    padding: 4px;
    max-height: 280px;
    overflow-y: auto;
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.25);
    display: flex;
    flex-direction: column;
    gap: 1px;
    animation: dropdown-enter 120ms ease-out;
  }

  :global(.dropdown-panel.menu-up) {
    animation: dropdown-enter-up 120ms ease-out;
  }

  @keyframes dropdown-enter {
    from { opacity: 0; transform: translateY(-4px); }
    to { opacity: 1; transform: translateY(0); }
  }

  @keyframes dropdown-enter-up {
    from { opacity: 0; transform: translateY(4px); }
    to { opacity: 1; transform: translateY(0); }
  }

  :global(.dropdown-panel .option) {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    padding: 0.4375rem 0.5rem;
    background: transparent;
    border: none;
    border-radius: var(--radius-xs);
    color: var(--color-text-primary);
    font: inherit;
    font-size: 13px;
    cursor: pointer;
    text-align: left;
    width: 100%;
    transition: background var(--t-fast) ease;
  }

  :global(.dropdown-panel .option:disabled) {
    opacity: 0.4;
    cursor: not-allowed;
  }

  :global(.dropdown-panel .option.active:not(:disabled)) {
    background: var(--color-bg-hover);
  }

  :global(.dropdown-panel .option.selected) {
    color: var(--color-accent);
    font-weight: 500;
  }

  :global(.dropdown-panel .option-icon) {
    display: inline-flex;
    color: var(--color-text-muted);
    flex-shrink: 0;
  }
  :global(.dropdown-panel .option.selected .option-icon) { color: var(--color-accent); }

  :global(.dropdown-panel .option-text) {
    display: flex;
    flex-direction: column;
    gap: 1px;
    flex: 1;
    min-width: 0;
  }

  :global(.dropdown-panel .option-label) {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  :global(.dropdown-panel .option-desc) {
    font-size: 11px;
    color: var(--color-text-muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  :global(.dropdown-panel .option-check) {
    display: inline-flex;
    color: var(--color-accent);
    flex-shrink: 0;
  }


  :global(.dropdown-panel .group-label) {
    padding: 0.375rem 0.5rem 0.125rem;
    font-size: 10px;
    text-transform: uppercase;
    letter-spacing: 0.05em;
    color: var(--color-text-muted);
    font-weight: 600;
  }

  :global(.dropdown-panel .option.in-group) {
    padding-left: 0.875rem;
  }

  :global(.dropdown-panel .empty) {
    padding: 0.625rem 0.5rem;
    font-size: 12px;
    color: var(--color-text-muted);
    text-align: center;
  }
</style>
