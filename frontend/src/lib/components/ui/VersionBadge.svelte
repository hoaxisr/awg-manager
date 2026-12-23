<script lang="ts" module>
  export type VersionBadgeKind = 'backend' | 'awg';
  export type BackendValue = 'kernel' | 'nativewg' | string;
  export type AwgValue = 'awg3.1' | 'awg3' | 'awg2.0' | 'awg1.5' | 'awg1.0' | 'wg' | string;
</script>

<script lang="ts">
  import { backendLabel } from '$lib/utils/backendAvailability';

  interface Props {
    kind: VersionBadgeKind;
    value: BackendValue | AwgValue;
  }

  let { kind, value }: Props = $props();

  const label = $derived.by(() => {
    if (kind === 'backend') {
      // Пустой вид — туннель, заведённый до выбора вида: он через модуль ядра.
      return backendLabel(value || 'kernel');
    }
    return ({
      'awg3.1': 'AWG 3.1',
      'awg3': 'AWG 3.0',
      'awg2.0': 'AWG 2.0',
      'awg1.5': 'AWG 1.5',
      'awg1.0': 'AWG 1.0',
      'wg': 'WireGuard',
    } as Record<string, string>)[value as string] ?? '';
  });

  const tone = $derived(kind === 'awg' && value !== 'wg' ? 'accent' : 'muted');
</script>

{#if label}
  <span class="vb tone-{tone}">{label}</span>
{/if}

<style>
  .vb {
    display: inline-flex;
    align-items: center;
    font-family: var(--font-mono);
    font-size: 10px;
    font-weight: 600;
    letter-spacing: 0.3px;
    padding: 2px 7px;
    border-radius: var(--radius-pill);
    white-space: nowrap;
  }

  .tone-accent {
    background: var(--color-accent-tint);
    /* Сам акцент на своей подложке — 3,5:1; ступень темнее (в тёмной теме — светлее). */
    color: var(--ndwu-color-brand-70);
  }

  .tone-muted {
    background: var(--color-bg-tertiary);
    color: var(--color-text-secondary);
  }
</style>
