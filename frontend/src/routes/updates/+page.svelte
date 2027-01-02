<script lang="ts">
	import { onMount } from 'svelte';
	import { LoadError, LoadingSpinner, PageContainer, PageHeader } from '$lib/components/layout';
	import { ComponentSetModal, ComponentsSection, ComponentsState, CoreSection } from '$lib/components/updates';
	import { hasHanded, takeHanded } from '$lib/components/updates/thirdPartyUpload.svelte';
	import { m } from '$lib/i18n';

	const components = new ComponentsState();
	// Файл выбран на странице компонента («Обновить из файла») — окно открывается сразу.
	let picking = $state(hasHanded());

	onMount(() => {
		const stop = components.start();
		return () => {
			stop();
			// Окно так и не открылось (страница не загрузилась): файл не всплывёт в следующий раз.
			takeHanded();
		};
	});
</script>

<PageContainer width="full">
	<PageHeader description={m.components_page_desc()} />

	<CoreSection operation={components.catalog?.operation?.kind} unlisted={Boolean(components.catalog?.catalogError)} />

	{#if components.catalog}
		<ComponentsSection state={components} onpick={() => (picking = true)} />
	{:else if components.loadError}
		<LoadError title={m.components_load_failed()} error={components.loadError} onretry={() => components.reload()} />
	{:else}
		<LoadingSpinner />
	{/if}
</PageContainer>

{#if picking && components.catalog}
	<ComponentSetModal state={components} onclose={() => (picking = false)} />
{/if}
