<!-- Список компонентов не получен: ни разу или в последний раз. Проверить ещё раз — кнопкой в разделе «AWG Manager». -->
<script lang="ts">
	import type { CatalogView } from '$lib/api/coreModules';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { m } from '$lib/i18n';
	import { formatRelativeTime } from '$lib/utils/format';
	import { serverNow } from '$lib/utils/serverClock';

	interface Props {
		catalog: Pick<CatalogView, 'receivedAt' | 'catalogError'>;
		/** Есть установленные, которые без обновления не запустятся. */
		waiting: boolean;
	}

	let { catalog, waiting }: Props = $props();

	const error = $derived(catalog.catalogError);
	const at = $derived(catalog.receivedAt);
	const fate = $derived(waiting ? m.components_list_waiting() : m.components_list_working());
</script>

{#if at === null}
	<Notice tone={error ? 'warn' : 'info'} text="{fate} {m.components_list_never_text()}" details={error?.message}>{m.components_list_never()}</Notice>
{:else if error}
	<Notice
		tone="warn"
		text="{m.components_list_stale_text({ ago: formatRelativeTime(new Date(at * 1000), serverNow()) })} {fate}"
		details={error.message}>{m.components_list_stale()}</Notice
	>
{/if}
