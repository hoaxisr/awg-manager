<script lang="ts">
	import { onMount } from 'svelte';
	import { LoadError, LoadingSpinner, PageContainer, PageHeader } from '$lib/components/layout';
	import { ComponentSetModal, ComponentsSection, ComponentsState } from '$lib/components/updates';
	import { m } from '$lib/i18n';

	const components = new ComponentsState();
	let picking = $state(false);

	onMount(() => components.start());
</script>

<PageContainer width="full">
	<PageHeader description={m.components_page_desc()} />

	{#if components.catalog}
		<ComponentsSection state={components} onpick={() => (picking = true)} />
	{:else if components.loadError}
		<LoadError title={m.components_load_failed()} error={components.loadError} onretry={() => components.reload()} />
	{:else}
		<LoadingSpinner />
	{/if}
</PageContainer>

{#if picking}
	<ComponentSetModal state={components} onclose={() => (picking = false)} />
{/if}
