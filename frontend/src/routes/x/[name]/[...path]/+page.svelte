<!-- Страница стороннего компонента (panel.md B25). -->
<script lang="ts">
	import { page } from '$app/state';
	import { PageProblem } from '$lib/components/layout';
	import ComponentPage from '$lib/shell/ComponentPage.svelte';
	import { modules } from '$lib/stores/modules';

	const name = $derived(page.params.name ?? '');
	const row = $derived($modules.data?.find((r) => r.name === name));
</script>

{#if row?.source === 'catalog'}
	<!-- Свой адрес у компонентов выпуска другой. -->
	<PageProblem status={404} />
{:else}
	<ComponentPage {name} base="/x/{name}" />
{/if}
