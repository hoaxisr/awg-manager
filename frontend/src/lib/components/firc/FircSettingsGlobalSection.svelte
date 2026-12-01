<script lang="ts">
  import { m } from '$lib/i18n';
  import type { FircExtConfig, FircInterfaceOption } from '$lib/types/firc';
  import { selectSelectableFircFallbackInterfaces } from '$lib/utils/fircFallback';
  import { formatIfaceLabel } from './fircSettingsIface';

  interface Props {
    extConfig: FircExtConfig;
    interfaces: FircInterfaceOption[];
  }

  let { extConfig = $bindable(), interfaces }: Props = $props();

  let selectedIfaceId = $derived(
    extConfig.globalTarget?.startsWith('iface:') ? extConfig.globalTarget.slice(6) : '',
  );
  // Выбранный интерфейс остаётся в списке, даже если сейчас его нет среди доступных.
  let options = $derived.by(() => {
    const base = selectSelectableFircFallbackInterfaces(interfaces);
    if (!selectedIfaceId || base.some((o) => o.id === selectedIfaceId)) return base;
    return [...base, interfaces.find((o) => o.id === selectedIfaceId) ?? { id: selectedIfaceId, role: 'tunnel' as const }];
  });
</script>

<section class="sec">
  <label class="sec-cap" for="firc-global">{m.firc_global_routing_mode()}</label>
  <select id="firc-global" class="inp" bind:value={extConfig.globalTarget}>
    <option value="">{m.firc_global_mode_rules()}</option>
    {#each extConfig.proxyGroups as pg (pg.id)}
      <option value={'pg:' + pg.id}>Global · {pg.name}</option>
    {/each}
    {#each options as opt (opt.id)}
      <option value={'iface:' + opt.id}>Global · {formatIfaceLabel(opt)}</option>
    {/each}
  </select>
</section>

<style>
  .sec {
    padding: 14px 14px;
    border: 1px solid var(--border);
    border-radius: 10px;
    background: var(--bg-secondary);
    display: flex;
    flex-direction: column;
    gap: 12px;
    width: 100%;
    max-width: 100%;
    min-width: 0;
    box-sizing: border-box;
    overflow: hidden;
  }

  .sec-cap {
    font-size: 11px;
    font-weight: 700;
    color: var(--text-secondary);
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }

  .inp {
    padding: 7px 10px;
    background: var(--bg-tertiary);
    border: 1px solid var(--border);
    border-radius: 6px;
    color: var(--text-primary);
    font-size: 12px;
    width: 100%;
    max-width: 100%;
    min-width: 0;
    box-sizing: border-box;
    transition: border-color 0.15s;
  }

  .inp:focus {
    outline: none;
    border-color: var(--accent);
  }
</style>
