<!-- Содержимое оболочки: страница или, на адресе компонента, его состояние (panel.md B20). -->
<script lang="ts" module>
	/** Компоненты, которые в этой вкладке уже были не запущены, — до следующего показа их страницы. */
	const down = new Set<string>();
</script>

<script lang="ts">
	import type { Snippet } from 'svelte';
	import { fromStore } from 'svelte/store';
	import { page } from '$app/state';
	import { LoadError, LoadingSpinner, PageContainer } from '$lib/components/layout';
	import { ModuleGate } from '$lib/components/layout/shell';
	import { m } from '$lib/i18n';
	import { moduleOf } from '$lib/modules/routes';
	import { catalog } from '$lib/stores/moduleCatalog';
	import { modules } from '$lib/stores/modules';
	import { gateFor } from './gate';

	let { children }: { children: Snippet } = $props();

	// Подписка — на время чтения `current`: страницам ядра и до входа запросов нет.
	const rows = fromStore(modules);
	const release = fromStore(catalog);
	const gate = $derived(gateFor(page.url.pathname, rows, release));

	let reloading = $state(false);

	// Пока компонента не было, его кусок не загрузился, и неудачный импорт браузер может помнить:
	// заново — только с перезагрузкой (B24). Цикла нет: новая вкладка перезагрузится, лишь если ядро
	// снова назовёт компонент незапущенным, а потом запущенным.
	$effect.pre(() => {
		const module = moduleOf(page.url.pathname);
		if (!module) return;
		if (gate.kind !== 'page') {
			if (rows.current.data) down.add(module);
		} else if (down.delete(module) && page.error && page.status !== 404) {
			reloading = true;
			location.reload();
		}
	});
</script>

<!-- Иначе остался бы заголовок прежней страницы. -->
<svelte:head>{#if gate.kind === 'error'}<title>AWG Manager</title>{/if}</svelte:head>

{#if gate.kind === 'card'}
	<!-- Отказ действия и ход не переезжают на карточку другого компонента. -->
	{#key gate.module}<ModuleGate {gate} />{/key}
{:else if gate.kind === 'error'}
	<PageContainer>
		<LoadError
			title={m.components_load_failed()}
			error={gate.error}
			onretry={() => Promise.all([modules.refetch(), catalog.refetch()])}
		/>
	</PageContainer>
{:else if gate.kind === 'wait' || reloading}
	<PageContainer><LoadingSpinner /></PageContainer>
{:else}
	{@render children()}
{/if}
