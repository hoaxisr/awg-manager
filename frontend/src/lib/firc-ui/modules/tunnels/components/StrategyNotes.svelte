<script lang="ts">
  import { t } from "../../../data/locale.svelte";

  import type { StrategyNote } from "../../../types";
  import { noteText } from "../strategies";

  let { notes = [] }: { notes?: StrategyNote[] } = $props();
</script>

{#if notes.length === 1}
  <div>{t("Note: {note}").replace("{note}", () => noteText(notes[0], t))}</div>
{:else if notes.length > 1}
  <div>
    {t("Notes:")}
    <ul>
      {#each notes as note, i (i)}<li>{noteText(note, t)}</li>{/each}
    </ul>
  </div>
{/if}

<style>
  ul {
    margin: 2px 0 0;
    padding-left: 1.2em;
    list-style: disc;
  }
</style>
