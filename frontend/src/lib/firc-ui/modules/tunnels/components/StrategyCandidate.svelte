<script lang="ts">
  import { locale, t } from "../../../data/locale.svelte";
  import type { StrategyPicks } from "../strategy-picks.svelte";
  import QuicBadge from "./QuicBadge.svelte";
  import StrategyNotes from "./StrategyNotes.svelte";

  import { ChevronRight } from "../../../components/ui/icons";
  import type { StrategyFound } from "../../../types";
  import { describe } from "../strategies";

  let {
    picks,
    c,
    named = false,
    title = "",
    mark,
    invalid,
  }: {
    picks: StrategyPicks;
    c: StrategyFound;
    named?: boolean;
    title?: string;
    mark: string;
    invalid: boolean;
  } = $props();

  const uid = $props.id();
  const about = $derived(describe(c.parts, t, locale.current));
</script>

{#if named || title}
  <div class="title">
    {#if named}
      <input
        class="name"
        autocomplete="off"
        autocapitalize="off"
        spellcheck="false"
        maxlength="64"
        aria-label={t("Name of strategy #{n}").replace("{n}", String(c.n))}
        aria-invalid={invalid || undefined}
        aria-describedby={mark ? `${uid}-mark` : undefined}
        value={picks.nameOf(c)}
        oninput={(event) => picks.rename(c.n, event.currentTarget.value.trim())}
      />
    {:else}
      {title}
    {/if}
    {#if c.proto === "quic"}<QuicBadge />{/if}
  </div>
{/if}
{#if mark}
  <div class="mark" id="{uid}-mark" role="alert">{mark}</div>
{/if}
{#if c.text}
  <details>
    <summary>
      <span class="about">{about || t("Text of the strategy")}</span><span class="chev"
        ><ChevronRight size={13} /></span
      >
    </summary>
    <StrategyNotes notes={c.notes} />
    <pre>{c.text}</pre>
  </details>
{:else if about}
  <div class="muted">{about}</div>
{/if}

<style>
  .title {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .name {
    flex: 0 1 14rem;
    min-width: 0;
    box-sizing: border-box;
    margin: 0 0 1px -6px;
    padding: 1px 5px;
    border: 1px dashed transparent;
    border-bottom-color: var(--text-2);
    border-radius: 4px;
    background: transparent;
    color: var(--text);
    font: inherit;
  }
  .name:hover {
    background: var(--bg-light);
  }
  .name:focus {
    outline: none;
    border-color: var(--accent);
    border-style: solid;
  }
  .name[aria-invalid] {
    border-color: var(--red);
  }
  :global(.off) .title {
    color: var(--text-2);
  }
  .muted,
  details {
    color: var(--text-2);
    font-size: 0.85rem;
    line-height: 1.35;
  }
  .mark {
    margin-top: 2px;
    color: var(--red);
    font-size: 0.85rem;
    line-height: 1.35;
  }
  summary {
    list-style: none;
    cursor: pointer;
  }
  summary::-webkit-details-marker {
    display: none;
  }
  summary:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }
  summary:hover {
    color: var(--text);
  }
  .about {
    padding-right: 17px;
  }
  .chev {
    display: inline-flex;
    margin-left: -13px;
    vertical-align: -2px;
    transition: transform 0.15s;
  }
  details[open] .chev {
    transform: rotate(90deg);
  }
  pre {
    margin: 4px 0;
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
</style>
