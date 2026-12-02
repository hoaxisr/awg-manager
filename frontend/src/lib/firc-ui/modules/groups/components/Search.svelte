<script lang="ts">
  import { getContext } from "svelte";

  import Kbd from "../../../components/ui/Kbd.svelte";
  import SearchClear from "../../../components/ui/SearchClear.svelte";
  import { t } from "../../../data/locale.svelte";
  import { hide, show } from "../../../lib/tooltip/tooltip.svelte";
  import { GROUPS_STORE_CONTEXT, type GroupsStore } from "../groups.svelte";

  import { Search } from "../../../components/ui/icons";
  import { MOD } from "../../../utils/keys";

  const store = getContext<GroupsStore>(GROUPS_STORE_CONTEXT);
  if (!store) {
    throw new Error("GroupsStore context is missing");
  }

  let inputRef: HTMLInputElement;
  let containerRef: HTMLDivElement;

  function showHint() {
    if (document.activeElement === inputRef || store.searchValue) return;
    show(containerRef, t("Search"), [MOD, "F"]);
  }

  function handleSearchShortcut(event: KeyboardEvent) {
    if (
      event.defaultPrevented ||
      event.altKey ||
      event.shiftKey ||
      !(event.ctrlKey || event.metaKey) ||
      /* By the key's place too: a Russian layout types a Cyrillic letter there. */
      (event.code !== "KeyF" && event.key.toLowerCase() !== "f") ||
      !inputRef?.getClientRects().length ||
      document.querySelector("[data-dialog-content]")
    ) {
      return;
    }
    event.preventDefault();
    inputRef.focus();
    inputRef.select();
  }

  function handleContainerClick() {
    inputRef?.focus();
  }

  function handleContainerPointerDown(event: PointerEvent) {
    const target = event.target;
    if (target instanceof HTMLInputElement) return;

    // Keep focus on input to avoid blur->focus flicker that retriggers layout transitions.
    event.preventDefault();
    inputRef?.focus();
  }
</script>

<svelte:window onkeydown={handleSearchShortcut} />

<div class="group-controls-search">
  <!-- svelte-ignore a11y_click_events_have_key_events -->
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div
    bind:this={containerRef}
    class="search-container"
    onclick={handleContainerClick}
    onpointerdown={handleContainerPointerDown}
    onpointerenter={showHint}
    onpointerleave={() => hide()}
    onfocusin={() => hide()}
  >
    <span class="icon-wrapper">
      <Search />
    </span>

    <div class="input-wrapper">
      <input
        bind:this={inputRef}
        type="search"
        class="search-input"
        placeholder={t("Search groups and rules...")}
        bind:value={store.searchValue}
      />
      <SearchClear bind:value={store.searchValue} />
      <span class="search-keys" aria-hidden="true"><Kbd keys={[MOD, "F"]} /></span>
    </div>
  </div>
</div>

<style>
  .group-controls-search {
    display: flex;
    align-items: center;
    flex: 0 1 auto;
    transition: flex-grow 0.3s ease;
    min-width: 0;
  }

  .search-container {
    --search-icon-size: 1.5rem;
    --search-collapsed-width: calc(var(--search-icon-size) + 1.2rem + 2px);
    background-color: var(--bg-light);
    padding: 0.6rem;
    border: 1px solid var(--bg-light-extra);
    border-radius: 0.5rem;
    color: var(--text-2);
    font: 400 1rem var(--font);
    display: flex;
    align-items: center;
    cursor: pointer;
    box-sizing: border-box;
    white-space: nowrap;
    width: auto;
    transition:
      background-color 0.1s ease-in-out,
      border-color 0.1s ease-in-out,
      box-shadow 0.1s ease-in-out,
      color 0.1s ease-in-out,
      width 0.3s cubic-bezier(0.25, 1, 0.5, 1);
  }

  .search-container:hover {
    background-color: var(--bg-light-extra);
    color: var(--text);
  }

  .search-container:focus-within,
  .search-container:has(.search-input:not(:placeholder-shown)) {
    cursor: text;
    background-color: var(--bg-light);
    color: var(--text);
    border-color: var(--accent);
    max-width: 100%;
    box-shadow:
      0 0 0 1px color-mix(in oklab, var(--accent) 45%, transparent),
      0 6px 18px -14px color-mix(in oklab, var(--accent) 35%, transparent);
  }

  .icon-wrapper {
    display: flex;
    align-items: center;
    justify-content: center;
    flex-shrink: 0;
  }

  .icon-wrapper :global(svg) {
    width: var(--search-icon-size);
    height: var(--search-icon-size);
  }

  .input-wrapper {
    display: flex;
    align-items: center;
    width: 0;
    margin-left: 0;
    overflow: hidden;
    transition:
      width 0.3s cubic-bezier(0.25, 1, 0.5, 1),
      margin-left 0.3s cubic-bezier(0.25, 1, 0.5, 1);
  }

  .search-container:focus-within .input-wrapper,
  .search-container:has(.search-input:not(:placeholder-shown)) .input-wrapper {
    margin-left: 0.3rem;
    width: min(700px, 50vw);
  }

  .search-input {
    appearance: none;
    border: none;
    background: transparent;
    outline: none;
    margin: 0;
    padding: 0;
    font: inherit;
    color: inherit;
    width: 100%;
    min-width: 0;
    flex: 1;
    margin-left: 0.8rem;
    text-overflow: ellipsis;
    opacity: 0;
    transition: opacity 0.2s ease;
  }

  .search-keys {
    display: inline-flex;
    margin: 0 0.3rem 0 0.5rem;
    pointer-events: none;
    opacity: 0;
    transition: opacity 0.2s ease;
  }

  .search-container:focus-within .search-keys {
    opacity: 0.6;
  }

  .search-input:not(:placeholder-shown) ~ .search-keys {
    display: none;
  }

  @media (hover: none) {
    .search-keys {
      display: none;
    }
  }

  .search-container:focus-within .search-input,
  .search-container:has(.search-input:not(:placeholder-shown)) .search-input {
    opacity: 1;
  }

  @media (max-width: 570px) {
    .search-keys {
      display: none;
    }

    .group-controls-search {
      flex: 1 1 auto;
      min-width: 0;
    }

    .search-container {
      --search-icon-size: 22px;
      --search-collapsed-width: calc(var(--search-icon-size) + 1.2rem + 2px);
      width: var(--search-collapsed-width);
      height: var(--search-collapsed-width);
      min-height: var(--search-collapsed-width);
      min-width: 0;
      padding: 0.6rem;
    }

    .search-container:focus-within,
    .search-container:has(.search-input:not(:placeholder-shown)) {
      width: 100%;
    }

    .search-container:focus-within .input-wrapper,
    .search-container:has(.search-input:not(:placeholder-shown)) .input-wrapper {
      width: 100%;
    }
  }
</style>
