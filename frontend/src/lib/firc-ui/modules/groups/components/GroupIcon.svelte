<script lang="ts">
  import { qureUrl } from "../group-icon";

  let { name, size = 22 }: { name?: string; size?: number } = $props();

  let failed = $state<string | null>(null);
</script>

<span class="group-icon" style:--group-icon-size="{size}px" aria-hidden="true">
  {#if name && failed !== name}
    <img
      src={qureUrl(name)}
      alt=""
      width={size}
      height={size}
      loading="lazy"
      decoding="async"
      referrerpolicy="no-referrer"
      draggable="false"
      onerror={() => (failed = name ?? null)}
    />
  {/if}
</span>

<style>
  .group-icon {
    display: inline-flex;
    flex: none;
    width: var(--group-icon-size);
    height: var(--group-icon-size);
  }

  img {
    width: 100%;
    height: 100%;
    object-fit: contain;
  }
</style>
