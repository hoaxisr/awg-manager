<script lang="ts">
  import { locale, t } from "../../../data/locale.svelte";
  import { fileFailure, strategyFailure } from "../strategies.svelte";
  import type { StrategyPicks } from "../strategy-picks.svelte";

  import { untickQuicText, untickText } from "../strategy-check-text";

  let {
    id,
    picks,
    problem,
    running,
    silent,
    notes,
  }: {
    id: string;
    picks: StrategyPicks;
    problem: unknown;
    running: boolean;
    silent: boolean;
    notes: string[];
  } = $props();
</script>

<div class="notes" {id}>
  {#if problem}
    <div class="bad" role="alert">{strategyFailure(problem)}</div>
  {/if}
  {#if picks.failure && picks.failure.n === 0}
    <div class="bad" role="alert">
      {(picks.failure.file ? fileFailure : strategyFailure)(picks.failure.error)}
    </div>
  {/if}
  {#if picks.over > 0 && !running}
    <div class="warn" role="status" data-too-many>
      {untickText(picks.over, picks.free, t, locale.current)}
    </div>
  {/if}
  {#if picks.overQuic > 0 && !running}
    <div class="warn" role="status" data-too-many-quic>
      {untickQuicText(picks.overQuic, picks.freeQuic, t, locale.current)}
    </div>
  {/if}
  {#if silent}
    <div class="warn">{t("The router does not answer, still asking")}</div>
  {/if}
  {#each notes.filter(Boolean) as note (note)}<div>{note}</div>{/each}
</div>
