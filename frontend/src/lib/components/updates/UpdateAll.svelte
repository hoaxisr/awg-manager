<!-- «Обновить все»: сколько компонентов и сколько скачается. Об одном говорит его строка. -->
<script lang="ts">
	import { updateAll, type CatalogView } from '$lib/api/coreModules';
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { formatBytes } from '$lib/utils/format';
	import type { Request } from '$lib/utils/request.svelte';

	interface Props {
		catalog: CatalogView;
		/** Отказ показывает раздел: под заголовком ему тесно. */
		request: Request;
		reload: () => Promise<unknown>;
	}

	let { catalog, request, reload }: Props = $props();

	const ready = $derived(catalog.modules.filter((e) => e.update));

	const send = () => void request.run(() => updateAll().then(reload));
</script>

{#if ready.length > 1}
	<div class="all">
		<span class="kv-muted">{m.components_download({ size: formatBytes(ready.reduce((sum, e) => sum + e.size, 0), 1) })}</span>
		<Button variant="primary" size="md" loading={request.busy} disabled={Boolean(catalog.operation)} onclick={send}>
			{m.components_update_all({ count: ready.length })}
		</Button>
	</div>
{/if}

<style>
	.all {
		display: flex;
		flex: none;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
	}
</style>
