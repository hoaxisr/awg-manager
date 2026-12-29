<!-- «Обзор» → карточка модуля: строки из `/api/m/<имя>/card`, только текстом. Не работающий модуль
     не спрашивают — состояние, причину и «Запустить» показывает панель из `/api/modules`.
     Перечитывает при показе, при переходе в `running` и по инвалидации `<имя>.card` (она же — после
     переподключения потока: invalidateAll). -->
<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { fetchCard, readCard } from '$lib/api/card';
	import { moduleAction, type ModuleRow } from '$lib/api/coreModules';
	import { LoadError, SaveError } from '$lib/components/layout';
	import { Badge, Button } from '$lib/components/ui';
	// Из файлов, а не из barrel: иначе вся страница «Обновлений» уехала бы в кусок «Обзора».
	import { reasonView } from '$lib/components/updates/componentReason';
	import { refusal, stateStatus } from '$lib/components/updates/view';
	import { onResourceInvalidated, type ResourceKey } from '$lib/stores/storeRegistry';
	import { modules } from '$lib/stores/modules';
	import { tunnels } from '$lib/stores/tunnels';
	import { Loaded } from '$lib/utils/loaded.svelte';
	import { Request } from '$lib/utils/request.svelte';
	import { locale, m } from '$lib/i18n';

	let { row }: { row: ModuleRow } = $props();

	// В обёртке: `null` от модуля — негодный ответ, а не «ещё не читали».
	const card = new Loaded(async () => ({ raw: await fetchCard(row.name) }));
	const running = $derived(row.state === 'running');
	const rows = $derived(card.data && readCard(row.name, row.source === 'thirdParty', card.data.raw, locale.current));
	const error = $derived(card.error ?? (rows === null && card.data ? new Error(m.overview_card_invalid()) : null));

	$effect(() => {
		if (running) untrack(() => void card.reload());
	});
	onMount(() =>
		onResourceInvalidated(`${row.name}.card` as ResourceKey, () => {
			if (running) void card.reload();
		}),
	);

	const titleFor = (name: string) => $modules.data?.find((r) => r.name === name)?.title[locale.current] ?? name;
	const shown = $derived(stateStatus(row, titleFor, $tunnels.data?.find((t) => t.id === row.waitingFor?.id)?.name));

	// Вывод компонента — на его странице, сюда он не помещается.
	const reason = $derived(row.reason && reasonView(row.reason));

	const start = new Request();
	async function run(): Promise<void> {
		await start.run(() => moduleAction(row.name, 'start'));
		await modules.refetch();
	}
</script>

{#if !running}
	<div class="kv-row">
		<span class="kv-label">{m.overview_card_state()}</span>
		<!-- `busy` бывает только у идущей операции, а состояние строки его не даёт. -->
		<span class="kv-value"><Badge state={shown.tone === 'busy' ? 'off' : shown.tone}>{shown.status}</Badge></span>
	</div>
	{#if reason && (reason.raw || reason.text !== shown.status)}
		<div class="kv-row">
			<span class="kv-label">{m.components_more_reason()}</span>
			<span class="kv-value">
				{reason.text}
				{#if reason.raw}<details><summary>{m.failure_details()}</summary>{reason.raw}</details>{/if}
			</span>
		</div>
	{/if}
	{#if row.actions.includes('start')}
		<Button variant="link" disabled={start.busy} onclick={() => void run()}>{m.common_start()}</Button>
	{/if}
	{#if start.error}
		<SaveError title={m.failure_not_done()} {...refusal(start.error, titleFor)} />
	{/if}
{:else if error}
	<LoadError title={m.overview_card_load_error()} {error} onretry={() => card.reload()} />
{:else if rows}
	{#each rows as line, i (i)}
		<div class="kv-row">
			{#if line.href}<a class="kv-link" href={line.href}>{line.label}</a>{:else}<span class="kv-label">{line.label}</span>{/if}
			<span class="kv-value">{#if line.tone}<Badge state={line.tone}>{line.value}</Badge>{:else}{line.value}{/if}</span>
		</div>
	{/each}
{:else}
	<span class="skeleton" style="height: 34px"></span>
{/if}

<style>
	/* Чужой текст без пробелов не должен вылезать на соседнюю карточку. */
	.kv-row {
		overflow-wrap: anywhere;
	}
	summary {
		cursor: pointer;
	}
	.kv-row :global(.badge) {
		white-space: normal;
	}
</style>
