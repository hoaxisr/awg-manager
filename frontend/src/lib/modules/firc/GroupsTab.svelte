<!-- Закладка «Группы»: порядок — приоритет, первая подходящая действует. -->
<script lang="ts">
	import Notice from '$lib/components/routing/Notice.svelte';
	import RouteTable from '$lib/components/routing/RouteTable.svelte';
	import SectionBar from '$lib/components/routing/SectionBar.svelte';
	import type { RouteRow, RouteWords } from '$lib/components/routing/routeRows';
	import { LoadError, LoadingSpinner } from '$lib/components/layout';
	import { Button, Input, Toggle } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { errorView } from './errors';
	import { rowsOf } from './groupRows';
	import { CHANGED, type GroupsStore } from './groups.svelte';

	interface Props {
		store: GroupsStore;
		/** Маршрутизация работает: иначе читать группы не у кого. */
		on: boolean;
		readonly?: boolean;
		/** Без них названия — не ссылки, а кнопок нет. */
		onopen?: (id: string) => void;
		onadd?: () => void;
		onbulk?: () => void;
	}

	let { store, on, readonly = false, onopen, onadd, onbulk }: Props = $props();

	let search = $state('');
	const rows = $derived(store.groups ? rowsOf(store.groups, store, search) : []);
	const refusal = $derived(
		store.actionError === null
			? null
			: store.actionError === CHANGED
				? { text: m.m_firc_groups_changed(), details: null }
				: errorView(store.actionError),
	);

	const words: RouteWords = {
		what: m.m_firc_col_group(),
		where: m.m_firc_col_target(),
		up: (group) => m.m_firc_group_up({ group }),
		down: (group) => m.m_firc_group_down({ group }),
		moved: ({ at, of }) => m.m_firc_group_moved({ group: at, of }),
	};
</script>

{#snippet toggle(row: RouteRow)}
	<Toggle
		size="sm"
		spinner="overlay"
		controlled
		checked={!row.off}
		loading={store.pending.has(row.key)}
		disabled={readonly || store.moving || store.pending.has(row.key)}
		ariaLabel={m.m_firc_group_toggle({ name: row.title })}
		onchange={(next) => void store.toggle(row.key, next)}
	/>
{/snippet}

{#if !on}
	<Plate>{m.m_firc_groups_off()}</Plate>
{:else}
	{#if store.error}
		<LoadError title={m.m_firc_groups_load()} error={store.error} onretry={store.load} />
	{/if}
	{#if refusal}
		<div class="refusal"><Notice tone="error" details={refusal.details}>{refusal.text}</Notice></div>
	{/if}
	{#if !store.groups}
		{#if !store.error}<LoadingSpinner />{/if}
	{:else}
		<SectionBar text={m.m_firc_groups_order()}>
			<div class="search">
				<Input type="search" ariaLabel={m.m_firc_search_label()} placeholder={m.m_firc_search()} value={search} oninput={(v) => (search = v)} fullWidth />
			</div>
			{#if onbulk && !readonly && store.groups.length > 1}<Button size="md" onclick={onbulk}>{m.m_firc_bulk()}</Button>{/if}
			{#if onadd && !readonly}<Button size="md" variant="primary" onclick={onadd}>{m.m_firc_group_add()}</Button>{/if}
		</SectionBar>
		{#if store.groups.length === 0}
			<Plate>{m.m_firc_groups_none()}</Plate>
		{:else if rows.length === 0}
			<p class="kv-muted" role="status">{m.m_firc_search_none()}</p>
		{:else}
			<!-- При поиске видны не все строки: порядок не меняют. -->
			<RouteTable
				{rows}
				{words}
				{onopen}
				readonly={readonly || search.trim() !== ''}
				onmove={(id, to) => void store.move(id, to)}
				tail={toggle}
			/>
		{/if}
	{/if}
{/if}

<style>
	.refusal {
		margin-bottom: 12px;
	}

	.search {
		min-width: 185px;
	}
</style>
