<!--
  Обёртка списков, строки которых правятся по номеру: пока список не перечитан,
  сверху причина с «Повторить», содержимое недоступно. Отказ после правки — ещё и
  уведомлением: плашка может быть выше экрана.
-->
<script lang="ts">
  import { untrack, type Snippet } from 'svelte';
  import { m } from '$lib/i18n';
  import LoadError from '$lib/components/layout/LoadError.svelte';
  import { notifyActionFailure } from '$lib/utils/failure';

  interface Props {
    /** Почему список устарел; null — свежий. */
    error: unknown;
    /** Список получен хоть раз: иначе это первая загрузка, а не устаревание. */
    loaded: boolean;
    onretry: () => Promise<void>;
    /** Содержимое не зависит от списка — оставить доступным. */
    open?: boolean;
    children?: Snippet;
  }

  let { error, loaded, onretry, open = false, children }: Props = $props();

  const title = $derived(loaded ? m.singbox_list_stale() : m.singbox_router_load_failed());

  $effect(() => {
    if (error !== null && loaded) untrack(() => notifyActionFailure(title, error));
  });
</script>

{#if error !== null}
  <div class="notice"><LoadError {title} {error} {onretry} /></div>
{/if}
<div class="guarded" inert={error !== null && !open}>{@render children?.()}</div>

<style>
  .notice {
    margin-bottom: 12px;
  }

  .guarded[inert] {
    opacity: 0.55;
  }
</style>
