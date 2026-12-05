<script lang="ts">
  import { t } from "../../data/locale.svelte";

  import { X } from "./icons";

  let { value = $bindable() }: { value: string } = $props();

  function clear(event: MouseEvent) {
    const button = event.currentTarget as HTMLElement;
    button.parentElement?.querySelector("input")?.focus();
    value = "";
  }
</script>

{#if value}
  <button
    type="button"
    class="search-clear"
    aria-label={t("Clear search")}
    onpointerdown={(e) => e.preventDefault()}
    onclick={clear}
  >
    <X size={16} aria-hidden="true" />
  </button>
{/if}

<style>
  .search-clear {
    display: inline-flex;
    flex: none;
    padding: 0.35rem;
    margin: -0.35rem -0.25rem -0.35rem 0;
    background: none;
    border: 0;
    border-radius: 0.35rem;
    color: var(--text-2);
    cursor: pointer;
  }

  .search-clear:hover,
  .search-clear:focus-visible {
    color: var(--text);
  }
</style>
