<script lang="ts">
  import { onDestroy } from "svelte";

  import { locale, t } from "../../../data/locale.svelte";
  import { poolPrefs } from "../../../data/pool-prefs.svelte";
  import { fetchPool, pool } from "../../../data/pool.svelte";

  import { GroupCollapse, GroupExpand } from "../../../components/ui/icons";
  import { pluralForm } from "../../../utils/plural";
  import { change, columns, groupRows, levels } from "../pool-strip";

  let { names }: { names: ReadonlyMap<string, string> } = $props();

  const POLL_MS = 60_000;

  const media = window.matchMedia("(max-width: 570px)");
  let narrow = $state(media.matches);
  const onMedia = () => (narrow = media.matches);
  media.addEventListener("change", onMedia);
  onDestroy(() => media.removeEventListener("change", onMedia));

  $effect(() => {
    if (!poolPrefs.current.strip) return;
    const poll = () => {
      if (document.visibilityState === "visible") void fetchPool();
    };
    poll();
    const timer = setInterval(poll, POLL_MS);
    document.addEventListener("visibilitychange", poll);
    return () => {
      clearInterval(timer);
      document.removeEventListener("visibilitychange", poll);
    };
  });

  let graph = $state<HTMLDivElement>();
  let picked = $state<number | null>(null);

  const data = $derived(pool.data);
  const cols = $derived(data ? columns(data.samples, data.now, narrow ? 24 : 48) : []);
  const heights = $derived(levels(cols));
  const newest = $derived(cols.findLastIndex((c) => c !== null));
  const shown = $derived(picked !== null && cols[picked] ? picked : null);
  const delta = $derived(data ? change(data.samples, data.now, data.entries) : null);
  const rows = $derived(data ? groupRows(data.groups, names) : []);

  const lang = $derived(locale.current === "ru" ? "ru-RU" : "en-US");
  const fmt = (n: number) => n.toLocaleString(lang);
  const clock = (at: number) =>
    new Date(at * 1000).toLocaleTimeString(lang, {
      hour: "2-digit",
      minute: "2-digit",
      hourCycle: "h23",
    });

  function label(n: number): string {
    const form = pluralForm(n, locale.current);
    if (narrow) {
      if (form === "one") return t("address");
      return form === "few" ? t("addresses (few)") : t("addresses");
    }
    if (form === "one") return t("address in the pool");
    return form === "few" ? t("addresses in the pool (few)") : t("addresses in the pool");
  }

  function signed(n: number): string {
    return n > 0 ? `+${fmt(n)}` : n < 0 ? `−${fmt(-n)}` : "0";
  }
</script>

<svelte:window
  onpointerdown={(e) => {
    if (!graph?.contains(e.target as Node)) picked = null;
  }}
/>

{#if data && poolPrefs.current.strip}
  <section class="pool-strip">
    <div class="head">
      <span><b>{fmt(data.entries)}</b> {label(data.entries)}</span>
      {#if delta}
        <span class="chip up">
          {signed(delta.value)}
          {#if !narrow}{delta.sinceStart ? t("since start") : t("per day")}{/if}
        </span>
      {/if}
      <span class="tail">
        {#if !narrow}
          <span class="chip">{t("limit")} <em>{fmt(data.limit)}</em></span>
        {/if}
        <span class="chip">{t("blocks")} <em>{fmt(data.blocks)}</em> / {fmt(data.blocksTotal)}</span
        >
        <button
          type="button"
          class="toggle"
          aria-expanded={poolPrefs.current.open}
          aria-label={t("Groups in the pool")}
          onclick={() => (poolPrefs.current.open = !poolPrefs.current.open)}
        >
          {#if poolPrefs.current.open}
            <GroupCollapse size={18} />
          {:else}
            <GroupExpand size={18} />
          {/if}
        </button>
      </span>
    </div>
    {#if poolPrefs.current.graph}
      <div
        bind:this={graph}
        class="pool-graph"
        class:on={shown !== null}
        role="img"
        aria-label="{fmt(data.entries)} {label(data.entries)}"
        onpointerleave={(e) => {
          if (e.pointerType !== "touch") picked = null;
        }}
      >
        <div class="cols">
          {#each cols as col, i (i)}
            <!-- svelte-ignore a11y_no_static_element_interactions -->
            <div
              class="pool-column"
              class:accent={i === (shown ?? newest)}
              class:empty={!col}
              onpointerenter={() => (picked = i)}
              onpointerdown={() => (picked = i)}
            >
              <i style:height="{Math.max(1, heights[i]) * 7 - 2}px"></i>
            </div>
          {/each}
        </div>
        {#if shown !== null}
          {@const at = ((shown + 0.5) / cols.length) * 100}
          <span
            class="pool-tip"
            style:left="{at}%"
            style:transform={at < 50
              ? "translate(12px, -50%)"
              : "translate(calc(-100% - 12px), -50%)"}
          >
            {clock(cols[shown]!.at)} <em>{fmt(cols[shown]!.entries)}</em>
          </span>
        {/if}
      </div>
    {/if}
    {#if poolPrefs.current.open && rows.length > 0}
      <ul class="groups">
        {#each rows as row (row.id)}
          <li class="pool-group">
            <span class="name">{row.name}</span>
            <span><i style:width="{row.share * 100}%"></i></span>
            <span class="count">{fmt(row.entries)}</span>
          </li>
        {/each}
      </ul>
    {/if}
  </section>
{/if}

<style>
  .pool-strip {
    display: flex;
    flex-direction: column;
    gap: 0.5rem;
    margin-bottom: 1rem;
    padding: 0.5rem;
    background: var(--bg-light);
    border: 1px solid var(--bg-light-extra);
    border-radius: 0.5rem;
    color: var(--text-2);
    font: 400 0.85rem var(--font);
  }
  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.35rem 0.5rem;
    padding-left: 0.35rem;
    white-space: nowrap;
  }
  b {
    color: var(--text);
    font-size: 1.15rem;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }
  em {
    color: var(--text);
    font-style: normal;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }
  .tail {
    display: inline-flex;
    align-items: center;
    gap: 0.5rem;
    margin-left: auto;
  }
  .chip {
    background: var(--bg-light-extra);
    border-radius: 1rem;
    padding: 0.12rem 0.6rem;
    font-size: 0.78rem;
  }
  .chip.up {
    background: color-mix(in oklab, var(--accent) 18%, transparent);
    color: var(--accent);
    font-weight: 600;
  }
  .toggle {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 2rem;
    height: 2rem;
    background: var(--bg-light);
    border: 1px solid var(--bg-light-extra);
    border-radius: 0.5rem;
    color: var(--text-2);
    cursor: pointer;
  }
  .toggle:hover,
  .toggle:focus-visible {
    background: var(--bg-light-extra);
    color: var(--text);
  }
  .pool-graph {
    position: relative;
    height: 56px;
    background: var(--bg-dark);
    border: 1px solid var(--border-light);
    border-radius: 0.5rem;
  }
  .pool-graph.on {
    border-color: var(--accent);
    box-shadow:
      0 0 0 1px color-mix(in oklab, var(--accent) 45%, transparent),
      0 6px 18px -14px color-mix(in oklab, var(--accent) 35%, transparent);
  }
  .cols {
    position: absolute;
    inset: 0 8px;
    display: flex;
    gap: 3px;
  }
  .pool-column {
    position: relative;
    flex: 1;
    min-width: 0;
  }
  .pool-column i {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 6px;
    border-radius: 1px;
    background: color-mix(in oklab, var(--accent) 38%, var(--bg-light-extra));
    -webkit-mask-image: repeating-linear-gradient(to top, #000 0 5px, transparent 5px 7px);
    mask-image: repeating-linear-gradient(to top, #000 0 5px, transparent 5px 7px);
  }
  .pool-column.empty i {
    opacity: 0.4;
  }
  .pool-column.accent i {
    background: var(--accent);
  }
  .pool-tip {
    position: absolute;
    top: 50%;
    padding: 0.2rem 0.6rem;
    background: var(--bg-light-extra);
    border: 1px solid var(--border-light);
    border-radius: 0.5rem;
    box-shadow: 0 6px 18px -8px #000;
    font-size: 0.75rem;
    white-space: nowrap;
    pointer-events: none;
  }
  .pool-tip em {
    margin-left: 0.45rem;
  }
  .groups {
    display: grid;
    grid-template-columns: minmax(5rem, max-content) 1fr max-content;
    gap: 0.35rem 0.8rem;
    margin: 0;
    padding: 0 0.35rem 0.15rem;
    list-style: none;
  }
  .pool-group {
    display: grid;
    grid-column: 1 / -1;
    grid-template-columns: subgrid;
    align-items: center;
  }
  .name {
    max-width: 16rem;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .pool-group i {
    display: block;
    height: 6px;
    min-width: 4px;
    border-radius: 99px;
    background: color-mix(in oklab, var(--accent) 38%, var(--bg-light-extra));
  }
  .count {
    color: var(--text);
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  @media (max-width: 570px) {
    .name {
      max-width: 8rem;
    }
  }
</style>
