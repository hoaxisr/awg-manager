<script lang="ts" module>
  import type { StateTone } from './tones';
  export type StatusDotVariant = StateTone | 'broken';
  export type StatusDotSize = 'sm' | 'md';
</script>

<script lang="ts">
  interface Props {
    variant?: StatusDotVariant;
    pulse?: boolean;
    size?: StatusDotSize;
    ariaLabel?: string;
  }

  let {
    variant = 'muted',
    pulse = false,
    size = 'md',
    ariaLabel,
  }: Props = $props();
</script>

<span
  class="dot variant-{variant} size-{size}"
  class:is-pulse={pulse}
  role={ariaLabel ? 'img' : undefined}
  aria-label={ariaLabel}
></span>

<style>
  .dot {
    display: inline-block;
    border-radius: 50%;
    flex-shrink: 0;
  }

  .size-sm { width: 6px; height: 6px; }
  .size-md { width: 8px; height: 8px; }

  .variant-success { background: var(--color-success); box-shadow: 0 0 6px var(--color-success-border); }
  .variant-error { background: var(--color-error); box-shadow: 0 0 6px var(--color-error-border); }
  .variant-warning { background: var(--color-warning); box-shadow: 0 0 6px var(--color-warning-border); }
  .variant-info { background: var(--color-info); box-shadow: 0 0 6px var(--color-info-border); }
  .variant-muted { background: var(--color-text-muted); box-shadow: 0 0 4px color-mix(in srgb, var(--color-text-muted) 40%, transparent); }
  .variant-broken { background: var(--color-broken); box-shadow: 0 0 6px var(--color-broken-border, var(--color-error-border)); }

  .is-pulse {
    animation: dot-pulse 1.4s ease-in-out infinite;
  }

  @keyframes dot-pulse {
    0%, 100% { opacity: 1; }
    50% { opacity: 0.4; }
  }
</style>
