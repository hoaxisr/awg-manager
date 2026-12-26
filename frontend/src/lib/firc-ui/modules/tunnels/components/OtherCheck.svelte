<script lang="ts">
  import Button from "../../../components/ui/Button.svelte";
  import { t } from "../../../data/locale.svelte";

  import type { StrategyCheckRes } from "../../../types";
  import { otherKind, otherText } from "../strategy-check-text";

  let {
    check,
    busy,
    onstop,
  }: { check: StrategyCheckRes | null; busy: boolean; onstop: () => void } = $props();
</script>

{#if check}
  <div class="other" data-other-check={check.id}>
    <span>{otherText(check, t)}</span>
    <Button
      small
      type="button"
      class="small-btn"
      inactive={busy}
      aria-disabled={busy}
      onclick={onstop}>{check.mode === "find" ? t("Stop") : t("Stop it")}</Button
    >
  </div>
{/if}

<div class="unseen" role="status" data-other-said>
  {check ? otherKind(check, t) : ""}
</div>
