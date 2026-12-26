<script lang="ts">
  import Button from "../../../components/ui/Button.svelte";
  import Select from "../../../components/ui/Select.svelte";
  import Tooltip from "../../../components/ui/Tooltip.svelte";
  import { interfaces } from "../../../data/interfaces.svelte";
  import { locale, t } from "../../../data/locale.svelte";
  import { ask } from "../../../utils/confirm.svelte";
  import { strategies } from "../strategies.svelte";
  import { STATE_POLL_MS, type TunnelsStore } from "../tunnels.svelte";
  import AdvancedSection from "./AdvancedSection.svelte";
  import RouterPoliciesRow from "./RouterPoliciesRow.svelte";
  import UplinkSelect from "./UplinkSelect.svelte";

  import { ChevronRight, Clear } from "../../../components/ui/icons";
  import type { DesyncKey, Tunnel } from "../../../types";
  import { groupedRows, rowVerdict } from "../desync";
  import { describeId } from "../strategies";
  import { agoText, fallbackOptions } from "../tunnel-editor";
  import { plain, type ClientTunnel } from "../tunnels-data";

  let { store, tunnel = $bindable() }: { store: TunnelsStore; tunnel: ClientTunnel } = $props();

  const saved = $derived(store.isSaved(tunnel.id));
  const rows = $derived(store.desyncRows[tunnel.id] ?? []);
  const groups = $derived(store.desyncGroups[tunnel.id] ?? []);
  const sections = $derived(groupedRows(groups, rows));
  let expanded = $state<Record<string, boolean>>({});
  const columns = $derived([
    { key: "key", label: t("Name") },
    { key: "strategy", label: t("Strategy") },
    { key: "wins", label: t("Worked") },
    { key: "losses", label: t("Failed") },
    { key: "at", label: t("Changed") },
  ] as const);
  type SortKey = (typeof columns)[number]["key"];
  type Sort = { key: SortKey; direction: "asc" | "desc" };
  let sorts = $state<Partial<Record<string, Sort>>>({});
  const tunnels = $derived(plain(store.data as Tunnel[]));
  const fallbackState = $derived(store.stateOf(tunnel.id)?.fallback);
  const fallbackChoices = $derived(fallbackOptions(tunnel, tunnels, interfaces.list, t));
  const fallbackName = $derived(
    fallbackChoices.find((o) => o.value === fallbackState?.target)?.label ??
      fallbackState?.target ??
      "",
  );
  let now = $state(Date.now() / 1000);

  $effect(() => {
    const id = tunnel.id;
    if (!saved || !store.polling) return;
    void store.loadDesync(id);
    const timer = setInterval(() => {
      now = Date.now() / 1000;
      void store.loadDesync(id);
    }, STATE_POLL_MS);
    return () => {
      clearInterval(timer);
      store.stopDesync(id);
    };
  });

  function pickFallback(value: string) {
    if (value === (tunnel.desyncFallback ?? "")) return;
    if (value === "") delete tunnel.desyncFallback;
    else tunnel.desyncFallback = value;
  }

  function toggleSort(id: string, key: SortKey) {
    const current = sorts[id];
    sorts[id] = {
      key,
      direction: current?.key === key && current.direction === "asc" ? "desc" : "asc",
    };
  }

  function sortRows(entries: DesyncKey[], sort: Sort | undefined) {
    if (!sort) return entries;
    const { key, direction } = sort;
    return [...entries].sort((a, b) => {
      const cmp =
        key === "strategy"
          ? rowVerdict(a, t).localeCompare(rowVerdict(b, t), undefined, { numeric: true })
          : key === "key"
            ? a.key.localeCompare(b.key)
            : a[key] - b[key];
      return direction === "asc" ? cmp : -cmp;
    });
  }

  const about = (row: DesyncKey) =>
    row.via === "fallback" || row.closed || row.wins === 0
      ? ""
      : describeId(row.strategy, strategies.rows, t, locale.current);

  async function clear() {
    const ok = await ask({
      tone: "warn",
      title: t("Clear the memory of {device}?").replace("{device}", () => tunnel.device),
      message: t("The tunnel forgets the strategies it found and looks for them again."),
      confirm: t("Clear"),
    });
    if (ok) await store.clearDesync(tunnel.id);
  }
</script>

{#snippet memoryTable(entries: DesyncKey[], id: string)}
  {#if entries.length === 0}
    <div class="empty">{t("Nothing learned yet")}</div>
  {:else}
    <div class="table-wrap">
      <table>
        <thead>
          <tr>
            {#each columns as column (column.key)}
              {@const sort = sorts[id]}
              <th
                class:num={column.key === "wins" || column.key === "losses"}
                aria-sort={sort?.key === column.key
                  ? sort.direction === "asc"
                    ? "ascending"
                    : "descending"
                  : undefined}
              >
                <button type="button" class="sort" onclick={() => toggleSort(id, column.key)}>
                  {column.label}
                  {#if sort?.key === column.key}
                    <span class="sort-dir" class:desc={sort.direction === "desc"}>
                      <ChevronRight size={12} />
                    </span>
                  {/if}
                </button>
              </th>
            {/each}
          </tr>
        </thead>
        <tbody>
          {#each sortRows(entries, sorts[id]) as row (row.proto + row.key)}
            {@const how = about(row)}
            <tr data-desync-row={row.key} data-desync-proto={row.proto}>
              <td class="key"
                >{row.key}{#if row.proto === "quic"}<span class="badge" data-desync-quic>QUIC</span
                  >{/if}</td
              >
              <td
                class:off={row.via !== "fallback" && (row.closed || row.wins === 0)}
                data-desync-verdict
                >{#if row.via === "fallback"}<span
                    class="badge via"
                    class:quiet={!row.learning}
                    data-desync-via={row.learning ? "learning" : "none"}>{rowVerdict(row, t)}</span
                  >{:else}{rowVerdict(row, t)}{/if}{#if how}<span class="how">{how}</span>{/if}</td
              >
              <td class="num" data-label={t("Worked")}>{row.wins}</td>
              <td class="num" data-label={t("Failed")}>{row.losses}</td>
              <td class="ago">{t("{ago} ago").replace("{ago}", () => agoText(now, row.at, t))}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}
{/snippet}

<section class="sec" data-desync-memory>
  <div class="sec-h">
    <span>{t("Strategy memory")}</span>
    <span class="count">{rows.length}</span>
    {#if store.desyncStale[tunnel.id]}
      <span class="stale" data-desync-stale>{t("Could not refresh")}</span>
    {/if}
    <span class="sp"></span>
    <Tooltip value={t(saved ? "Clear the memory" : "Save the tunnel first")}>
      <Button small aria-label={t("Clear the memory")} inactive={!saved} onclick={clear}>
        <Clear size={18} />
      </Button>
    </Tooltip>
  </div>
  <div class="hint intro">
    {t("The tunnel tries ways to get past blocking and keeps the one that worked for each name")}
  </div>
  {#if groups.length > 1}
    {#each sections as group (group.id)}
      <div class="memory-group" data-desync-group={group.id}>
        <button
          type="button"
          class="group-toggle"
          aria-expanded={expanded[group.id] ?? false}
          onclick={() => (expanded[group.id] = !expanded[group.id])}
        >
          <span class="chev" class:open={expanded[group.id]}><ChevronRight size={16} /></span>
          <span>{group.id ? group.name.trim() || t("untitled") : t("Other domains")}</span>
          <span class="count">{group.rows.length}</span>
        </button>
        {#if expanded[group.id]}
          {@render memoryTable(group.rows, group.id)}
        {/if}
      </div>
    {/each}
  {:else if rows.length === 0}
    <div class="empty" data-desync-empty>{t("Nothing learned yet")}</div>
  {:else}
    {@render memoryTable(rows, "")}
  {/if}
</section>

<section class="sec" data-desync-connection>
  <div class="sec-h">
    <span>{t("Connection")}</span>
  </div>
  <div class="row">
    <div class="label">
      <div class="name">{t("Way out to the internet")}</div>
      <div class="hint">{t("Where the tunnel's own connections go")}</div>
    </div>
    <div class="controls">
      <span class="field"><UplinkSelect bind:tunnel {tunnels} /></span>
    </div>
  </div>
  <div class="row">
    <div class="label">
      <div class="name">{t("Fallback")}</div>
      <div class="hint">{t("Where flows go when no strategy opens them")}</div>
      {#if fallbackState}
        <div
          class="hint"
          class:bad={!fallbackState.up}
          id="desync-fallback-state-{tunnel.id}"
          data-desync-fallback-state
        >
          {t(fallbackState.up ? "Fallback: {target} — up" : "Fallback: {target} — down").replace(
            "{target}",
            () => fallbackName,
          )}
        </div>
      {/if}
    </div>
    <div class="controls">
      <span class="field">
        <Select
          ariaLabel={t("Fallback")}
          describedby={fallbackState ? `desync-fallback-state-${tunnel.id}` : undefined}
          options={fallbackChoices}
          bind:selected={() => tunnel.desyncFallback ?? "", pickFallback}
        />
      </span>
    </div>
  </div>
  <RouterPoliciesRow {store} bind:tunnel />
  <AdvancedSection {store} bind:tunnel />
</section>

<style>
  .sec-h {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    padding: 8px 14px;
    font-weight: 600;
    font-size: 1.05rem;
    background: var(--bg-light);
  }
  .sp {
    flex: 1;
  }
  .count {
    font-variant-numeric: tabular-nums;
    opacity: 0.75;
  }
  .intro {
    padding: 10px 14px;
  }
  .empty {
    padding: 14px;
    color: var(--text-2);
    font-size: 0.9rem;
    border-top: 1px solid var(--bg-light);
  }
  .stale {
    color: var(--orange);
    font-size: 0.8rem;
    font-weight: 400;
  }
  .memory-group {
    border-top: 1px solid var(--bg-light);
  }
  .group-toggle {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    padding: 8px 14px;
    background: none;
    border: 0;
    color: var(--text);
    font: inherit;
    font-weight: 600;
    text-align: left;
    overflow-wrap: anywhere;
    cursor: pointer;
  }
  .group-toggle .count {
    flex: none;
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
  .table-wrap {
    padding-bottom: 6px;
    border-top: 1px solid var(--bg-light);
  }
  table {
    width: 100%;
    border-collapse: collapse;
    font-size: 0.9rem;
  }
  th,
  td {
    padding: 6px 14px;
    text-align: left;
    overflow-wrap: anywhere;
  }
  th:nth-child(n + 3),
  td:nth-child(n + 3) {
    white-space: nowrap;
  }
  th {
    color: var(--text-2);
    font-weight: 600;
    font-size: 0.8rem;
  }
  .sort {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 0;
    border: 0;
    background: none;
    color: inherit;
    font: inherit;
    cursor: pointer;
  }
  .sort:hover,
  .sort-dir {
    color: var(--text);
  }
  .sort-dir {
    display: inline-flex;
    transform: rotate(-90deg);
  }
  .sort-dir.desc {
    transform: rotate(90deg);
  }
  tbody tr {
    border-top: 1px solid var(--bg-light);
  }
  .num {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .key {
    font-family: var(--font-mono, monospace);
  }
  .ago {
    color: var(--text-2);
  }
  .off {
    color: var(--text-2);
  }
  .how {
    display: block;
    color: var(--text-2);
    font-size: 0.8rem;
    line-height: 1.3;
    text-wrap: pretty;
  }
  .badge {
    margin-left: 8px;
    padding: 1px 6px;
    border-radius: 1rem;
    background: color-mix(in oklab, var(--accent) 22%, transparent);
    color: var(--accent);
    font-family: inherit;
    font-size: 0.7rem;
    font-weight: 600;
    white-space: nowrap;
    vertical-align: 1px;
  }
  .via {
    margin-left: -6px;
    vertical-align: baseline;
    font-size: 0.8rem;
  }
  .via.quiet {
    background: var(--bg-light);
    color: var(--text-2);
  }
  .sec :global(.row) {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 320px;
    align-items: center;
    gap: 24px;
    padding: 12px;
    border-top: 1px solid var(--bg-light);
  }
  .sec :global(.hint) {
    font-size: 0.85rem;
    color: var(--text-2);
  }
  .sec :global(.hint.bad) {
    color: var(--red);
  }
  .sec :global(.controls) {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
  }
  .sec :global(.field) {
    display: inline-flex;
    align-items: center;
    gap: 8px;
  }
  @media (min-width: 901px) {
    th:first-child {
      width: 36%;
    }
    th:nth-child(n + 3) {
      width: 1px;
    }
  }
  @media (max-width: 900px) {
    thead {
      display: block;
    }
    thead tr {
      display: flex;
      flex-wrap: wrap;
      gap: 4px 12px;
      padding: 6px 14px;
    }
    th {
      padding: 0;
    }
    table,
    tbody {
      display: block;
    }
    tbody tr {
      display: flex;
      flex-wrap: wrap;
      gap: 2px 14px;
      padding: 6px 14px;
    }
    td {
      padding: 0;
    }
    td.key,
    td[data-desync-verdict] {
      flex: 1 0 100%;
      min-width: 0;
    }
    td.num {
      text-align: left;
    }
    td[data-label]::before {
      content: attr(data-label) ": ";
      color: var(--text-2);
    }
    .ago {
      margin-left: auto;
    }
  }
  @media (max-width: 700px) {
    .sec :global(.row) {
      grid-template-columns: 1fr;
      gap: 8px;
    }
  }
</style>
