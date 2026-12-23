<script lang="ts">
  import { m } from '$lib/i18n';
  import { isIPv6Subnet, normalizeSubnet, parseSubnets, serializeSubnets } from '$lib/utils/subnets';

  interface Props {
    value: string;
    /** Сохраняет список; false — сервер отказал. */
    onChange: (next: string) => Promise<boolean>;
    inputId?: string;
    /**
     * Принимать ли IPv6. Такие исключения действуют только при включённом
     * перехвате IPv6, и бэкенд без него их отвергает — поэтому новую запись не
     * берём сразу, с понятной причиной. Уже сохранённые IPv6-записи остаются
     * видны (помечены как недействующие), чтобы их можно было убрать.
     */
    allowIPv6?: boolean;
  }
  let { value, onChange, inputId, allowIPv6 = false }: Props = $props();

  // Оптимистичное локальное состояние (см. PortChipsInput): onChange сохраняет
  // асинхронно, value лагает. $effect ресинкает при внешнем изменении.
  let chips = $state<string[]>([]);
  $effect(() => {
    chips = parseSubnets(value);
  });

  let draft = $state('');
  let invalidValue = $state<string | null>(null);
  let ipv6OffValue = $state<string | null>(null);

  // Отказ: на экране — сохранённое, а не то, что не записалось.
  async function save() {
    if (!(await onChange(serializeSubnets(chips)))) chips = parseSubnets(value);
  }

  function commitDraft() {
    const raw = draft.trim();
    if (!raw) return;
    const parts = raw.split(/[,\s]+/).filter(Boolean);
    const additions: string[] = [];
    const seen = new Set(chips);
    for (const p of parts) {
      const n = normalizeSubnet(p);
      if (!n) {
        invalidValue = p;
        return;
      }
      if (!allowIPv6 && isIPv6Subnet(n)) {
        ipv6OffValue = p;
        return;
      }
      if (seen.has(n)) continue;
      seen.add(n);
      additions.push(n);
    }
    draft = '';
    invalidValue = null;
    ipv6OffValue = null;
    if (additions.length === 0) return;
    chips = [...chips, ...additions];
    void save();
  }

  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Enter' || e.key === ',') {
      e.preventDefault();
      commitDraft();
    }
  }

  function remove(c: string) {
    chips = chips.filter((x) => x !== c);
    void save();
  }
</script>

<div class="port-chips">
  <div class="chips-box">
    {#each chips as c (c)}
      {@const inert = !allowIPv6 && isIPv6Subnet(c)}
      <span class="port-chip" class:inert title={inert ? m.sb_router_chips_subnet_inert() : undefined}>
        {c}
        <button type="button" class="chip-x" onclick={() => remove(c)} aria-label={m.sb_router_chips_subnet_remove()}>✕</button>
      </span>
    {/each}
    <input
      id={inputId}
      class="chip-input"
      type="text"
      bind:value={draft}
      onkeydown={onKeydown}
      oninput={() => {
        invalidValue = null;
        ipv6OffValue = null;
      }}
      placeholder={m.sb_router_chips_subnet_placeholder()}
    />
  </div>
  {#if invalidValue !== null}<div class="port-error">{m.sb_router_chips_subnet_invalid({ value: invalidValue })}</div>{/if}
  {#if ipv6OffValue !== null}<div class="port-error">{m.sb_router_chips_subnet_ipv6_off({ value: ipv6OffValue })}</div>{/if}
</div>

<style>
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
  .port-chip.inert {
    color: var(--text-muted);
    text-decoration: line-through;
    border-style: dashed;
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
