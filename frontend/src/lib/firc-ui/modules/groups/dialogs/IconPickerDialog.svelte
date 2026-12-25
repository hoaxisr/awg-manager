<script lang="ts">
  import Pagination from "../../../components/Pagination.svelte";
  import Button from "../../../components/ui/Button.svelte";
  import GenericDialog from "../../../components/ui/GenericDialog.svelte";
  import SearchClear from "../../../components/ui/SearchClear.svelte";
  import { t } from "../../../data/locale.svelte";
  import GroupIcon from "../components/GroupIcon.svelte";

  import { Search } from "../../../components/ui/icons";
  import { findIcons, iconLabel, loadIconRegistry } from "../group-icon";
  import { QURE_ICONS } from "../qure-icons";

  type Props = {
    open: boolean;
    value?: string;
    onapply: (icon: string | undefined) => void;
    onclose: () => void;
  };
  let { open, value, onapply, onclose }: Props = $props();

  const pageSize = 36;
  let page = $state(1);
  let grid: HTMLDivElement;
  let searchInput = $state<HTMLInputElement>();
  let icons = $state.raw<readonly string[]>([]);
  let status = $state<"loading" | "failed" | "ready">("loading");
  let query = $state("");
  let chosen = $state<string | undefined>(undefined);
  let results = $derived(findIcons(icons, query));
  let shown = $derived(results.slice((page - 1) * pageSize, page * pageSize));

  $effect.pre(() => {
    if (!open) return;
    setQuery("");
    chosen = value;
  });

  $effect(() => {
    if (!open) return;
    const timer = setTimeout(() => searchInput?.focus(), 0);
    return () => clearTimeout(timer);
  });

  $effect(() => {
    if (!open) return;
    let active = true;
    status = "loading";
    loadIconRegistry().then(
      (loaded) => {
        if (!active) return;
        icons = loaded;
        status = "ready";
        goToPage(1);
      },
      () => {
        if (!active) return;
        icons = QURE_ICONS;
        status = "failed";
      },
    );
    return () => {
      active = false;
    };
  });

  function setQuery(next: string) {
    query = next;
    goToPage(1);
  }

  function goToPage(next: number) {
    page = next;
    if (grid) grid.scrollTop = 0;
  }

  function apply() {
    onapply(chosen);
    onclose();
  }
</script>

<GenericDialog {open} title={t("Group icon")} maxWidth={460} on:close={onclose} on:submit={apply}>
  <div slot="body" class="icon-picker">
    <div class="current">
      <GroupIcon name={chosen} size={32} />
      <span class="current-name">{chosen ?? t("No icon")}</span>
    </div>
    <label class="search">
      <Search size={16} aria-hidden="true" />
      <input
        bind:this={searchInput}
        type="search"
        placeholder={t("Search icons...")}
        aria-label={t("Search icons...")}
        bind:value={() => query, setQuery}
      />
      <SearchClear bind:value={() => query, setQuery} />
    </label>
    <div bind:this={grid} class="grid" role="group" aria-label={t("Icons")}>
      {#each shown as name (name)}
        <button
          type="button"
          class="tile"
          title={name}
          aria-label={name}
          aria-pressed={chosen === name}
          onclick={() => (chosen = name)}
          ondblclick={apply}
        >
          <GroupIcon {name} size={32} />
          <span class="tile-name">{iconLabel(name)}</span>
        </button>
      {:else}
        <p class="empty">{status === "loading" ? t("Loading...") : t("No icons found")}</p>
      {/each}
    </div>
    <Pagination totalItems={results.length} {pageSize} currentPage={page} onPageChange={goToPage} />
    {#if status === "failed"}
      <p class="source" role="status">{t("Extended icon catalog unavailable")}</p>
    {/if}
    <p class="source">
      {t("Icons:")}
      <a
        href="https://github.com/hoaxisr/firc/blob/main/tools/icon-registry/README.md"
        target="_blank"
        rel="noopener noreferrer"
        >Qure, Orz-3, blackmatrix7, Dashboard Icons, Simple Icons, Lucide</a
      >
    </p>
  </div>
  <div slot="actions" class="icon-actions">
    <Button
      type="button"
      class="reset"
      disabled={chosen === undefined}
      onclick={() => (chosen = undefined)}>{t("No icon")}</Button
    >
    <Button type="button" onclick={onclose}>{t("Cancel")}</Button>
    <Button type="submit" class="primary">{t("Done")}</Button>
  </div>
</GenericDialog>

<style>
  .icon-picker {
    display: flex;
    flex-direction: column;
    gap: 0.6rem;
    min-width: 0;
  }

  .current {
    display: flex;
    align-items: center;
    gap: 0.6rem;
    min-height: 2rem;
  }

  .current-name {
    color: var(--text);
    font-weight: 600;
    overflow-wrap: anywhere;
  }

  .search {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    padding: 0.45rem 0.75rem;
    border-radius: 0.5rem;
    border: 1px solid var(--bg-light-extra);
    background-color: var(--bg-dark-extra);
    color: var(--text-2);
  }

  .search:focus-within {
    border-color: var(--accent);
  }

  .search input {
    flex: 1 1 auto;
    min-width: 0;
    border: 0;
    outline: none;
    background: transparent;
    color: var(--text);
    font: inherit;
  }

  .search input::-webkit-search-cancel-button {
    display: none;
  }

  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(4.25rem, 1fr));
    gap: 0.3rem;
    height: min(18rem, 45vh);
    overflow-y: auto;
    align-content: start;
    padding: 0.15rem;
  }

  .tile {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 0.25rem;
    min-width: 0;
    padding: 0.4rem 0.2rem 0.3rem;
    border: 1px solid transparent;
    border-radius: 0.5rem;
    background: none;
    color: var(--text-2);
    font: inherit;
    cursor: pointer;
  }

  .tile:hover {
    background-color: var(--bg-light);
    color: var(--text);
  }

  .tile[aria-pressed="true"] {
    border-color: var(--accent);
    background-color: var(--bg-light);
    color: var(--text);
  }

  .tile-name {
    max-width: 100%;
    font-size: 0.7rem;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .empty {
    grid-column: 1 / -1;
    margin: 1rem 0;
    text-align: center;
    color: var(--text-2);
  }

  .source {
    margin: 0;
    font-size: 0.75rem;
    color: var(--text-2);
  }

  .source a {
    color: inherit;
  }

  .icon-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    width: 100%;
    justify-content: flex-end;
  }

  .icon-actions :global(.reset) {
    margin-right: auto;
  }
</style>
