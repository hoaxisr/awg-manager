<script lang="ts">
  import Button from "../../../components/ui/Button.svelte";
  import Select from "../../../components/ui/Select.svelte";
  import { locale, t } from "../../../data/locale.svelte";
  import { loadStrategies, strategies } from "../../tunnels/strategies.svelte";

  import type { Rule, StrategyProto } from "../../../types";
  import { AUTO, pinWith, searchOptions, strategyOptions } from "../../tunnels/strategies";

  let {
    rule = $bindable(),
    open,
    id,
    refusal,
    onchange,
  }: {
    rule: Rule;
    open: boolean;
    id: string;
    refusal: string;
    onchange: () => void;
  } = $props();

  let query = $state("");

  $effect(() => {
    if (open) void loadStrategies(true);
  });

  const tcp = $derived(rule.strategy?.tcp ?? AUTO);
  const quic = $derived(rule.strategy?.quic ?? AUTO);

  function view(proto: StrategyProto, selected: string) {
    const all = strategyOptions(strategies.rows, proto, selected, t, locale.current);
    const shown = new Set(searchOptions(all, query).map((o) => o.value));
    return all.map((o) => ({ ...o, hidden: !shown.has(o.value) }));
  }

  const tcpOptions = $derived(view("tcp", tcp));
  const quicOptions = $derived(view("quic", quic));

  function pick(proto: StrategyProto, value: string) {
    rule.strategy = pinWith(rule.strategy, proto, value);
    onchange();
  }
</script>

<div class="rule-strategy">
  {#if open}
    <div class="panel" {id} data-rule-strategy-panel>
      <input
        type="search"
        class="search"
        placeholder={t("Search strategies")}
        aria-label={t("Search strategies")}
        bind:value={query}
        data-strategy-search
      />
      <div class="proto">
        <span class="proto-name" aria-hidden="true">TCP</span>
        <Select
          ariaLabel={t("TCP strategy")}
          options={tcpOptions}
          selected={tcp}
          onValueChange={(v) => pick("tcp", v)}
          disabled={!strategies.loaded}
          data-strategy-tcp
        />
      </div>
      <div class="proto">
        <span class="proto-name" aria-hidden="true">QUIC</span>
        <Select
          ariaLabel={t("QUIC strategy")}
          options={quicOptions}
          selected={quic}
          onValueChange={(v) => pick("quic", v)}
          disabled={!strategies.loaded}
          data-strategy-quic
        />
      </div>
      {#if strategies.failed && !strategies.loaded}
        <div class="load-error">
          <span class="bad">{t("Could not load strategies")}</span>
          <Button small onclick={() => void loadStrategies(true)}>{t("Try again")}</Button>
        </div>
      {/if}
    </div>
  {/if}
  {#if rule.strategyError}
    <div class="bad line" role="note" data-rule-strategy-error>{rule.strategyError}</div>
  {/if}
  {#if refusal}
    <div class="bad line" role="alert" data-rule-strategy-refusal>{refusal}</div>
  {/if}
</div>

<style>
  .rule-strategy {
    grid-column: 3 / 5;
    display: flex;
    flex-direction: column;
    gap: 0.3rem;
    min-width: 0;
    padding: 0.1rem 0.1rem 0.3rem;
  }

  .panel {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.4rem 0.8rem;
    min-width: 0;
  }

  .search {
    flex: 0 1 12rem;
    min-width: 6rem;
    border: none;
    border-bottom: 1px solid var(--bg-light-extra);
    background: transparent;
    font-size: 0.95rem;
    font-family: var(--font);
    color: var(--text);
    padding: 0.15rem 0;
  }

  .search:focus-visible {
    outline: none;
    border-bottom-color: var(--accent);
  }

  .proto {
    display: inline-flex;
    align-items: center;
    gap: 0.35rem;
    min-width: 0;
  }

  .proto-name {
    font-size: 0.8rem;
    font-weight: 600;
    color: var(--text-2);
  }

  .proto :global(.select-wrap),
  .proto :global([data-select-trigger]) {
    min-width: 0;
    max-width: 100%;
  }

  .load-error {
    display: inline-flex;
    align-items: center;
    gap: 0.5rem;
  }

  .bad {
    color: var(--red);
  }

  .line {
    font-size: 0.8rem;
    line-height: 1.25;
    overflow-wrap: anywhere;
  }

  @media (max-width: 700px) {
    .rule-strategy {
      grid-column: 2 / 4;
      padding-left: 3.75rem;
    }

    .search {
      flex: 1 0 100%;
    }
  }
</style>
