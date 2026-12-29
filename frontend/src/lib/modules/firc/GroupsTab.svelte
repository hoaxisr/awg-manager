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
	import BulkBar from './BulkBar.svelte';
	import { rowsOf } from './groupRows';
	import { CHANGED, type GroupsStore } from './groups.svelte';
	import NewGroupDrawer from './NewGroupDrawer.svelte';

	interface Props {
		store: GroupsStore;
		/** Маршрутизация работает: иначе читать группы не у кого. */
		on: boolean;
		readonly?: boolean;
		/** Без него названия — не ссылки. */
		onopen?: (id: string) => void;
	}

	let { store, on, readonly = false, onopen }: Props = $props();

	let creating = $state(false);
	/** Созданная не встала на выбранное место. */
	let stuck = $state(false);
	/** `null` — не выбирают. */
	let picked = $state.raw<ReadonlySet<string> | null>(null);
	const picking = $derived(readonly ? null : picked);
	/** Удалённые из выбора выпадают сами. */
	const ids = $derived((store.groups ?? []).flatMap((g) => (picking?.has(g.id) ? [g.id] : [])));

	function pick(id: string, on: boolean) {
		const next = new Set(picked);
		if (on) next.add(id);
		else next.delete(id);
		picked = next;
	}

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
		disabled={readonly || store.moving || store.pending.has(row.key) || store.pending.has('bulk')}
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
			{#if !readonly && store.groups.length > 1}
				<Button size="md" onclick={() => (picked = picked ? null : new Set())}>{m.m_firc_bulk()}</Button>
			{/if}
			{#if !readonly}<Button size="md" variant="primary" onclick={() => (creating = true)}>{m.m_firc_group_add()}</Button>{/if}
		</SectionBar>
		{#if stuck}<div class="refusal"><Notice tone="warn">{m.m_firc_new_stuck()}</Notice></div>{/if}
		{#if store.groups.length === 0}
			<Plate>{m.m_firc_groups_none()}</Plate>
		{:else if rows.length === 0}
			<p class="kv-muted" role="status">{m.m_firc_search_none()}</p>
		{:else}
			<!-- При поиске видны не все строки: порядок не меняют, а выбирать можно. -->
			<RouteTable
				{rows}
				{words}
				{onopen}
				pick={picking ? { chosen: picking, onpick: pick } : undefined}
				readonly={readonly || (!picking && search.trim() !== '')}
				onmove={picking && search.trim() !== '' ? undefined : (id, to) => void store.move(id, to)}
				tail={toggle}
			/>
		{/if}
		{#if picking}<BulkBar {store} {ids} ondone={() => (picked = null)} />{/if}
	{/if}
{/if}

{#if creating && on && !readonly}
	<NewGroupDrawer
		{store}
		onclose={() => (creating = false)}
		ondone={(failed) => {
			creating = false;
			stuck = failed;
		}}
	/>
{/if}

<style>
	.refusal {
		margin-bottom: 12px;
	}

	.search {
		min-width: 185px;
	}
</style>
