<script lang="ts">
  import { m } from '$lib/i18n';
  import { parsePortsString, serializePorts, parseDraftEntries, portKey, portLabel, type PortEntry } from '$lib/utils/ports';
  import { createChipEdits } from './chipEdits.svelte';

  interface Props {
    value: string;
    /** Сохраняет список; false — сервер отказал. */
    onChange: (next: string) => Promise<boolean>;
    inputId?: string;
  }
  let { value, onChange, inputId }: Props = $props();

  const edits = createChipEdits(
    () => parsePortsString(value),
    (next) => onChange(serializePorts(next)),
  );
  const chips = $derived(edits.list);

  let draft = $state('');
  let error = $state('');

  function commitDraft() {
    const raw = draft.trim();
    if (!raw) return;
    const r = parseDraftEntries(raw);
    if (!r.ok) {
      error = r.error;
      return;
    }
    // Accept the whole draft or none; drop entries already present (existing
    // chips or duplicates within the same paste).
    const add = (list: PortEntry[]) => {
      const seen = new Set(list.map(portKey));
      return [...list, ...r.entries.filter((e) => !seen.has(portKey(e)) && seen.add(portKey(e)))];
    };
    draft = '';
    error = '';
    if (add(chips).length === chips.length) return;
    void edits.apply(add);
  }

  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Enter' || e.key === ',') {
      e.preventDefault();
      commitDraft();
    }
  }

  function remove(c: PortEntry) {
    void edits.apply((list) => list.filter((x) => portKey(x) !== portKey(c)));
  }
</script>

<div class="port-chips">
  <div class="chips-box">
    {#each chips as c (portKey(c))}
      <span class="port-chip">
        {portLabel(c)}
        <button type="button" class="chip-x" onclick={() => remove(c)} aria-label={m.sb_router_chips_port_remove()}>✕</button>
      </span>
    {/each}
    <input
      id={inputId}
      class="chip-input"
      type="text"
      bind:value={draft}
      onkeydown={onKeydown}
      oninput={() => (error = '')}
      placeholder={m.sb_router_chips_port_placeholder()}
    />
  </div>
  {#if error}<div class="port-error">{error}</div>{/if}
</div>

<style>
  /* Box mirrors StatusDrawer .inp (radius/bg/border) so the chip field reads
     as a normal input within the drawer. */
  .chips-box {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: center;
    padding: 5px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-sm);
    background: var(--bg-primary);
  }
  /* Removable chip — same shape/vars as sb-router SelectedTemplatesRow. */
  .port-chip {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    background: var(--bg-tertiary);
    border: 1px solid var(--border);
    border-radius: var(--radius-sm);
    padding: 3px 4px 3px 8px;
    font-size: 12.5px;
    font-family: var(--font-mono);
    color: var(--text-primary);
  }
  .chip-x {
    background: transparent;
    border: 0;
    color: var(--text-muted);
    cursor: pointer;
    padding: 2px;
    display: inline-flex;
    align-items: center;
    transition: color var(--t-fast);
  }
  .chip-x:hover {
    color: var(--text-primary);
  }
  .chip-input {
    flex: 1;
    min-width: 110px;
    border: none;
    background: transparent;
    color: var(--text-primary);
    padding: 2px;
    outline: none;
    font-size: 12.5px;
    font-family: inherit;
  }
  .chip-input::placeholder {
    color: var(--text-muted);
  }
  .port-error {
    color: var(--error);
    font-size: 11.5px;
    margin-top: 6px;
  }
</style>
