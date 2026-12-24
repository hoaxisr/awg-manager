<script lang="ts">
  import Button from "../../../components/ui/Button.svelte";
  import { locale, t } from "../../../data/locale.svelte";
  import QuicBadge from "./QuicBadge.svelte";
  import StrategyNotes from "./StrategyNotes.svelte";

  import { ChevronRight } from "../../../components/ui/icons";
  import type { StrategyRow } from "../../../types";
  import {
    allSites,
    describe,
    isRefused,
    missingFileNote,
    noteText,
    statusOf,
  } from "../strategies";

  let {
    row,
    running,
    busy,
    failure,
    oncheck,
    onremove,
    onupload,
  }: {
    row: StrategyRow;
    running: boolean;
    busy: boolean;
    failure: string;
    oncheck: () => void;
    onremove: () => void;
    onupload: (name: string, file: File) => void;
  } = $props();

  const uid = $props.id();
  let open = $state(false);
  let picker = $state<HTMLInputElement>();

  const status = $derived(statusOf(row, running, t, locale.current));
  const about = $derived(describe(row.parts, t, locale.current));
  const sites = $derived(allSites(row, t));
  const needed = $derived(row.code === "file");
  const missing = $derived(row.code ? undefined : missingFileNote(row.notes));
  const wanted = $derived((needed ? row.arg : missing?.arg) ?? "");
  const answer = $derived(row.code && !needed ? row.error : "");

  function picked() {
    const file = picker?.files?.[0];
    if (picker) picker.value = "";
    if (file && wanted) onupload(wanted, file);
  }
</script>

<li class="item" data-strategy-row={row.id || `file:${row.name}`}>
  <div class="head">
    <span class="dot {status.tone}" data-strategy-dot={status.tone} aria-hidden="true"></span>
    <button
      type="button"
      class="toggle"
      aria-expanded={open}
      aria-controls={open ? uid : undefined}
      aria-describedby="{uid}-status"
      onclick={() => (open = !open)}
    >
      <span class="name">{row.name}</span>
      {#if row.proto === "quic"}<QuicBadge />{/if}
      <span class="chev" class:open><ChevronRight size={14} /></span>
    </button>
    <div class="told">
      <div
        class="status"
        class:warn={status.tone === "warn"}
        id="{uid}-status"
        data-strategy-status
      >
        {status.text}
      </div>
      {#if missing}
        <div class="status">{noteText(missing, t)}</div>
      {/if}
      {#if wanted}
        <div class="status" id="{uid}-upload">
          {t("Running desync tunnels restart after the upload")}
        </div>
      {/if}
    </div>
    <div class="acts">
      {#if wanted}
        <Button
          small
          class={needed ? "act main-act" : "act"}
          inactive={busy}
          aria-label={t("Upload the file {name}").replace("{name}", () => wanted)}
          aria-describedby="{uid}-upload"
          onclick={() => picker?.click()}>{t("Upload")}</Button
        >
        <input type="file" hidden bind:this={picker} onchange={picked} />
      {/if}
      {#if !isRefused(row)}
        <Button
          small
          class="act"
          aria-label={t("Check the strategy {name}").replace("{name}", () => row.name)}
          onclick={oncheck}
          data-strategy-check>{t("Check")}</Button
        >
      {/if}
      <Button
        small
        class="act"
        inactive={busy}
        aria-label={t("Delete the strategy {name}").replace("{name}", () => row.name)}
        onclick={onremove}
        data-strategy-delete>{t("Delete")}</Button
      >
    </div>
  </div>
  {#if failure}
    <div class="failure" role="alert">{failure}</div>
  {/if}
  {#if open}
    <div class="more" id={uid} data-strategy-more>
      {#if about}<div>{about}</div>{/if}
      {#if sites}<div>{sites}</div>{/if}
      <StrategyNotes notes={row.notes?.filter((note) => note !== missing)} />
      {#if answer}<div>
          {t("The router's answer: {error}").replace("{error}", () => answer)}
        </div>{/if}
      {#if row.text}<pre>{row.text}</pre>{/if}
    </div>
  {/if}
</li>

<style>
  .item {
    border-top: 1px solid var(--border-light);
  }
  .head {
    position: relative;
    display: grid;
    grid-template-columns: 20px minmax(0, 1fr) auto;
    align-items: center;
    gap: 2px 8px;
    padding: 10px 14px;
  }
  .dot {
    box-sizing: border-box;
    width: 10px;
    height: 10px;
    border-radius: 50%;
    justify-self: center;
  }
  .dot.good {
    background: var(--green);
  }
  .dot.bad {
    background: var(--red);
  }
  .dot.warn {
    background: var(--yellow-bright);
  }
  .dot.idle {
    border: 2px solid var(--text-2);
  }
  .toggle {
    display: flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
    padding: 0;
    border: 0;
    background: none;
    color: var(--text);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .toggle::after {
    content: "";
    position: absolute;
    inset: 0;
  }
  .toggle:focus-visible {
    outline: none;
  }
  .toggle:focus-visible::after {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
    border-radius: 4px;
  }
  .name {
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .chev {
    display: inline-flex;
    flex: none;
    color: var(--text-2);
    transition: transform 0.15s;
  }
  .chev.open {
    transform: rotate(90deg);
  }
  .told {
    grid-column: 2;
    min-width: 0;
  }
  .status {
    color: var(--text-2);
    font-size: 0.85rem;
    line-height: 1.35;
    overflow-wrap: anywhere;
  }
  .status.warn {
    color: var(--yellow-bright);
  }
  .acts {
    position: relative;
    z-index: 1;
    grid-column: 3;
    grid-row: 1 / 3;
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .acts :global(.act) {
    padding: 0.3rem 0.7rem;
    font-size: 0.85rem;
  }
  .acts :global(.main-act) {
    border-color: var(--bg-light-extra);
    background: var(--bg-light-extra);
    color: var(--text);
  }
  .failure,
  .more {
    padding: 0 14px 10px 42px;
    font-size: 0.85rem;
    overflow-wrap: anywhere;
  }
  .failure {
    color: var(--red);
  }
  .more {
    display: flex;
    flex-direction: column;
    gap: 6px;
    color: var(--text-2);
  }
  pre {
    margin: 0;
    padding: 8px 10px;
    border-radius: 8px;
    background: var(--bg-medium);
    color: var(--text);
    font-family: var(--font-mono);
    font-size: 0.8rem;
    line-height: 1.5;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  @media (max-width: 700px) {
    .head {
      grid-template-columns: 20px minmax(0, 1fr);
    }
    .acts {
      grid-column: 2;
      grid-row: auto;
      margin: 4px 0 0 -0.7rem;
    }
    .acts:has(:global(.main-act)) {
      margin-left: 0;
    }
  }
</style>
