<script lang="ts">
  import { iconUrl } from "../group-icon";

  let { name, size = 22 }: { name?: string; size?: number } = $props();

  let url = $derived(name && iconUrl(name));
  let failed = $state<string>();
</script>

<span class="group-icon" style:--group-icon-size="{size}px" aria-hidden="true">
  {#if url && failed !== url}
    {#key url}
      <img
        src={url}
        class:monochrome={name?.startsWith("simpleicons.") || name?.startsWith("lucide.")}
        alt=""
        width={size}
        height={size}
        loading="lazy"
        decoding="async"
        referrerpolicy="no-referrer"
        draggable="false"
        onerror={(event) => (failed = (event.currentTarget as HTMLImageElement).src)}
      />
    {/key}
  {/if}
</span>

<style>
  .group-icon {
    display: inline-flex;
    flex: none;
    width: var(--group-icon-size);
    height: var(--group-icon-size);
  }

  /* awgm: чёрные значки выворачиваем только на тёмной теме — на светлой они бы пропали */
  :global([data-theme="dark"]) .monochrome {
    filter: invert(1);
  }

  img {
    width: 100%;
    height: 100%;
    object-fit: contain;
  }
</style>
