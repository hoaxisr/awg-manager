<!-- Страницы нет (panel.md B21) или она не открылась. -->
<script lang="ts">
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import PageContainer from './PageContainer.svelte';
	import PageHeader from './PageHeader.svelte';

	let { status, message }: { status: number; message?: string } = $props();

	const title = $derived(status === 404 ? m.page_not_found() : m.page_broken());
</script>

<!-- PageHeader со своим `title` заголовок вкладки не ставит: остался бы от прежней страницы. -->
<svelte:head><title>{title} - AWG Manager</title></svelte:head>

<PageContainer width="narrow">
	<PageHeader {title} />
	{#if status === 404}
		<a class="kv-link" href="/">{m.page_to_overview()}</a>
	{:else}
		{#if message}<p class="message">{message}</p>{/if}
		<Button variant="primary" size="md" onclick={() => location.reload()}>{m.page_reload()}</Button>
	{/if}
</PageContainer>

<style>
	.message {
		margin: 0 0 16px;
		overflow-wrap: anywhere;
	}
</style>
