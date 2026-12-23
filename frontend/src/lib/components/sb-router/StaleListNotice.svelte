<!-- Списки sing-box не прочитались: причина и «Повторить». -->
<script lang="ts">
  import { m } from '$lib/i18n';
  import LoadError from '$lib/components/layout/LoadError.svelte';

  interface Props {
    /** Почему список устарел; null — свежий. */
    error: unknown;
    /** Список получен хоть раз: иначе это первая загрузка, а не устаревание. */
    loaded: boolean;
    onretry: () => Promise<void>;
  }

  let { error, loaded, onretry }: Props = $props();
</script>

{#if error !== null}
  <div class="notice">
    <LoadError title={loaded ? m.singbox_list_stale() : m.singbox_router_load_failed()} {error} {onretry} />
  </div>
{/if}

<style>
  .notice {
    margin: 12px 0;
  }
</style>
