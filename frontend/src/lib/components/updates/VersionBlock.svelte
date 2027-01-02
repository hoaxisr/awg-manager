<!-- Почему версию из списка не поставить; «нужен AWG Manager» ведёт к его обновлению. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { CORE_UPDATE_HREF } from '$lib/utils/settingsLink';
	import { blockText, type Block } from './versions';

	let { block }: { block: Block } = $props();
</script>

{#if block.needsCore}
	{m.components_needs()} <a class="kv-link" href={CORE_UPDATE_HREF}>AWG Manager {block.needsCore}</a>
{:else}
	{blockText(block)}
{/if}
