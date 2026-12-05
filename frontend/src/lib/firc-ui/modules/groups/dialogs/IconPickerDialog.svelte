<script lang="ts">
  import Button from "../../../components/ui/Button.svelte";
  import GenericDialog from "../../../components/ui/GenericDialog.svelte";
  import SearchClear from "../../../components/ui/SearchClear.svelte";
  import { t } from "../../../data/locale.svelte";
  import GroupIcon from "../components/GroupIcon.svelte";

  import { Search } from "../../../components/ui/icons";
  import { findIcons } from "../group-icon";

  type Props = {
    open: boolean;
    value?: string;
    onapply: (icon: string | undefined) => void;
    onclose: () => void;
  };
  let { open, value, onapply, onclose }: Props = $props();

  let query = $state("");
  let chosen = $state<string | undefined>(undefined);
  let shown = $derived(findIcons(query));

  $effect.pre(() => {
    if (!open) return;
    query = "";
    chosen = value;
  });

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
        type="search"
        placeholder={t("Search icons...")}
        aria-label={t("Search icons...")}
        bind:value={query}
      />
      <SearchClear bind:value={query} />
    </label>
    <div class="grid" role="group" aria-label={t("Icons")}>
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
          <span class="tile-name">{name}</span>
        </button>
      {:else}
        <p class="empty">{t("No icons found")}</p>
      {/each}
    </div>
    <p class="source">
      {t("Icons:")}
      <a href="https://github.com/Koolson/Qure" target="_blank" rel="noopener noreferrer">Qure</a>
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
