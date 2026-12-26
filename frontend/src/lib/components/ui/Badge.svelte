<script lang="ts" module>
  import type { Snippet } from 'svelte';
  export type BadgeVariant = 'default' | 'accent' | 'purple' | 'success' | 'error' | 'warning' | 'info' | 'muted' | 'dotted';
  export type BadgeSize = 'xs' | 'sm' | 'md';
</script>

<script lang="ts">
  interface Props {
    variant?: BadgeVariant;
    size?: BadgeSize;
    uppercase?: boolean;
    mono?: boolean;
    /** Fully rounded ends (like VersionBadge / AWG Kernel). */
    pill?: boolean;
    /** Optional native tooltip; rendered as the span's title attribute. */
    title?: string;
    /** Tighter horizontal padding (e.g. +N overflow chips). */
    compact?: boolean;
    /** Плашка состояния как у роутера: прописные, точка слева, малый радиус. */
    state?: 'ok' | 'off' | 'warn' | 'err';
    children: Snippet;
  }

  let {
    variant = 'default',
    size = 'sm',
    uppercase = false,
    mono = false,
    pill = false,
    title,
    compact = false,
    state,
    children,
  }: Props = $props();
</script>

<span
  class="badge"
  class:variant-default={variant === 'default'}
  class:variant-accent={variant === 'accent'}
  class:variant-purple={variant === 'purple'}
  class:variant-success={variant === 'success'}
  class:variant-error={variant === 'error'}
  class:variant-warning={variant === 'warning'}
  class:variant-info={variant === 'info'}
  class:variant-muted={variant === 'muted'}
  class:variant-dotted={variant === 'dotted'}
  class:size-xs={size === 'xs'}
  class:size-sm={size === 'sm'}
  class:size-md={size === 'md'}
  class:is-uppercase={uppercase}
  class:is-mono={mono}
  class:is-pill={pill}
  class:is-compact={compact}
  class:is-state={!!state}
  class:state-ok={state === 'ok'}
  class:state-off={state === 'off'}
  class:state-warn={state === 'warn'}
  class:state-err={state === 'err'}
  {title}
>
  {#if state}<span class="state-dot"></span>{/if}
  {@render children()}
</span>

<style>
  /* ndw: tag/ndwu-tag.component.scss, badge/ndwu-badge.tokens.scss — тон задают фон и рамка,
     текст у всех тонов один (gray-80); скругление radius-XL */
  .badge {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 0.125rem 0.5rem;
    border-radius: var(--radius-pill);
    border: 1px solid transparent;
    color: var(--ndwu-color-gray-80);
    font-weight: 400;
    line-height: 1.4;
    white-space: nowrap;
  }

  .size-xs { font-size: 10px; padding: 1px 6px; line-height: 1.2; }
  .size-xs.is-compact { padding: 2px 2px; min-width: 0; }
  .size-sm { font-size: 11px; padding: 1px 8px; }
  .size-md { font-size: 12px; padding: 2px 8px; }

  .is-pill {
    border-radius: var(--radius-pill);
  }

  .is-uppercase { text-transform: uppercase; letter-spacing: 0.04em; }
  .is-mono { font-family: var(--font-mono); }

  .variant-default {
    background: var(--ndwu-color-gray-10);
    border-color: var(--ndwu-color-gray-20);
  }

  .variant-accent,
  .variant-info {
    background: var(--ndwu-color-brand-10);
    border-color: var(--ndwu-color-brand-15);
  }

  .variant-purple {
    background: var(--ndwu-color-violet-10);
    border-color: var(--ndwu-color-violet-15);
  }

  .variant-success {
    background: var(--ndwu-color-green-10);
    border-color: var(--ndwu-color-green-15);
  }

  .variant-error {
    background: var(--ndwu-color-red-10);
    border-color: var(--ndwu-color-red-15);
  }

  .variant-warning {
    background: var(--ndwu-color-yellow-10);
    border-color: var(--ndwu-color-yellow-15);
  }

  .variant-muted {
    background: var(--ndwu-color-gray-5);
    color: var(--ndwu-color-gray-50);
    border-color: var(--ndwu-color-gray-20);
  }

  .variant-dotted {
    background: transparent;
    color: var(--color-text-muted);
    border-style: dotted;
    border-color: color-mix(in srgb, var(--color-text-muted) 40%, transparent);
    opacity: 0.68;
    cursor: pointer;
  }

  /* Плашка состояния роутера: цвета из --awgm-state-* (app.css), светлая и тёмная тема */
  .is-state {
    gap: 6px;
    padding: 3px 10px;
    border-radius: var(--radius-xs);
    font-size: 12px;
    line-height: 1.4;
    text-transform: uppercase;
    letter-spacing: 0.3px;
    color: var(--awgm-state-fg);
    background: var(--awgm-state-bg);
    border-color: var(--awgm-state-border);
  }
  .state-ok { --awgm-state-fg: var(--awgm-state-ok-fg); --awgm-state-bg: var(--awgm-state-ok-bg); --awgm-state-border: var(--awgm-state-ok-border); }
  .state-off { --awgm-state-fg: var(--awgm-state-off-fg); --awgm-state-bg: var(--awgm-state-off-bg); --awgm-state-border: var(--awgm-state-off-border); }
  .state-warn { --awgm-state-fg: var(--awgm-state-warn-fg); --awgm-state-bg: var(--awgm-state-warn-bg); --awgm-state-border: var(--awgm-state-warn-border); }
  .state-err { --awgm-state-fg: var(--awgm-state-err-fg); --awgm-state-bg: var(--awgm-state-err-bg); --awgm-state-border: var(--awgm-state-err-border); }
  .state-dot {
    flex: none;
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: currentColor;
  }
</style>
