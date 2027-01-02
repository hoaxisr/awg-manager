<!-- Длинный список показывается частями. -->
<script lang="ts" module>
	/** Столько строк видно сразу и прибавляется по «Показать ещё». */
	export const PART = 50;
</script>

<script lang="ts">
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';

	let { total, shown = $bindable() }: { total: number; shown: number } = $props();
</script>

{#if total > shown}
	<div class="kv-links"><Button variant="link" onclick={() => (shown += PART)}>{m.common_show_more()}</Button></div>
{/if}
