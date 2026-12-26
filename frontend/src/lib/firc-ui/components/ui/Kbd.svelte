<script lang="ts">
  let { keys, class: className = "" }: { keys: string[]; class?: string } = $props();
</script>

<span class="kbd {className}">
  {#each keys as key}<kbd>{key}</kbd>{/each}
</span>

<style>
  .kbd {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    flex: none;
  }

  kbd {
    display: inline-block;
    min-width: 1.4em;
    box-sizing: border-box;
    padding: 2px 5px 1px;
    font: 600 11px/1.2 var(--font);
    text-align: center;
    color: var(--text);
    /* awgm: токены вместо тёмных #23253a и #3a3d55 — на светлой теме буквы сливались с фоном */
    background: var(--bg-light-extra);
    border: 1px solid var(--border-light);
    border-bottom-width: 2px;
    border-radius: 4px;
  }
</style>
