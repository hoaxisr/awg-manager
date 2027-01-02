<!-- Адрес, которого у самой панели нет: страница компонента или его состояние (panel.md B20, B25). -->
<script lang="ts">
	import { fromStore } from 'svelte/store';
	import { page } from '$app/state';
	import { checkUpdate } from '$lib/api/coreUpdate';
	import { LoadError, LoadingSpinner, PageContainer, PageProblem } from '$lib/components/layout';
	import { ModuleGate } from '$lib/components/layout/shell';
	import { m } from '$lib/i18n';
	import ComponentPage from '$lib/shell/ComponentPage.svelte';
	import { gateFor } from '$lib/shell/gate';
	import { catalog } from '$lib/stores/moduleCatalog';
	import { modules } from '$lib/stores/modules';

	// Подписка — на время чтения `current`: пока адрес ясен без каталога, его не спрашивают.
	const rows = fromStore(modules);
	const release = fromStore(catalog);
	const gate = $derived(gateFor(page.url.pathname, rows, release));

	/** Списка нет у самого ядра — пусть спросит сервер ещё раз; ответ придёт подсказкой. */
	const reread = () =>
		gate.kind === 'error' && gate.unlisted ? checkUpdate().catch(() => catalog.refetch()) : Promise.all([modules.refetch(), catalog.refetch()]);
</script>

<!-- Иначе остался бы заголовок прежней страницы. -->
<svelte:head>{#if gate.kind === 'error'}<title>AWG Manager</title>{/if}</svelte:head>

{#if gate.kind === 'page'}
	{#key gate.base}<ComponentPage name={gate.module} base={gate.base} />{/key}
{:else if gate.kind === 'card'}
	<!-- Отказ действия и ход не переезжают на карточку другого компонента. -->
	{#key gate.module}<ModuleGate {gate} />{/key}
{:else if gate.kind === 'error'}
	<PageContainer>
		<LoadError title={m.components_load_failed()} error={gate.error} onretry={reread} />
	</PageContainer>
{:else if gate.kind === 'wait'}
	<PageContainer><LoadingSpinner /></PageContainer>
{:else}
	<PageProblem status={404} />
{/if}
