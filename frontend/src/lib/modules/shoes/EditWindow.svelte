<script lang="ts" module>
	import DnsServerDrawer from '$lib/components/routing/DnsServerDrawer.svelte';
	import { ownServers } from '$lib/components/routing/dnsServers';
	import { focusRow } from '$lib/components/routing/focusRow';
	/** Открытое окно правки. `tag` или `index` `null` — новое. */
	export type Editing =
		| { kind: 'group'; tag: string | null; added?: (tag: string) => void }
		| { kind: 'list'; tag: string | null; focus?: 'via'; added?: (tags: string[]) => void }
		| { kind: 'rewrite'; index: number | null }
		| { kind: 'dns'; index: number | null }
		/** Готовые наборы; `added` — из правила: тогда нужны только списки, а `taken` в нём уже отмечены. */
		| { kind: 'sets'; added?: (tags: string[]) => void; taken?: string[] };
</script>

<script lang="ts">
	// Окна правки экрана: берут из черновика и кладут в него же функциями модели.
	import type { Added } from './added';
	import type { Target } from './api';
	import { addFromCatalog, addSets } from './catalog';
	import CatalogDrawer from './CatalogDrawer.svelte';
	import GroupDrawer from './GroupDrawer.svelte';
	import ListDrawer from './ListDrawer.svelte';
	import { putDns, putGroup, putRewrite, removeDns, removeGroup, removeList, removeRewrite, saveList, type Draft } from './model';
	import RewriteDrawer from './RewriteDrawer.svelte';
	import type { ShoesPage } from './state.svelte';
	// Окно группы поверх готовых наборов — это же окно правки вторым слоем.
	import EditWindow from './EditWindow.svelte';

	interface Props {
		page: ShoesPage;
		draft: Draft;
		editing: Editing;
		/** Что отменяется вместе с неприменённым. */
		added: Added;
		touched: boolean;
		onclose: () => void;
	}

	let { page, draft, editing, added: kept, touched = $bindable(), onclose }: Props = $props();

	/** Окно поверх готовых наборов. */
	let over = $state.raw<Editing | null>(null);

	const model = $derived(draft.model);
	const common = $derived({ model, state: page.state, tunnels: page.tunnels, busy: page.saving, onclose });

	function apply(next: Draft | null) {
		if (next) page.edit(next);
		onclose();
	}

	/** Ссылки, на которую вернулся бы фокус, больше нет. */
	function remove(next: Draft | null, index: number) {
		const section = `rows-${editing.kind}`;
		apply(next);
		if (next) void focusRow(section, index);
	}

	function applySets(added: ((tags: string[]) => void) | undefined, ids: string[], target: Target, via: string | null) {
		if (!added) {
			kept.accept();
			return apply(addFromCatalog(draft, ids, target, via));
		}
		const { draft: next, tags } = addSets(draft, ids, via);
		apply(next);
		added([...tags.values()]);
	}
</script>

{#if editing.kind === 'group'}
	{@const group = model.groups.find((g) => g.tag === editing.tag) ?? null}
	<GroupDrawer
		{...common}
		{group}
		bind:touched
		ondone={(g) => {
			// До закрытия: после него `editing` уже нет.
			const { added } = editing;
			apply(putGroup(draft, g));
			added?.(g.tag);
		}}
		ondelete={() => group && remove(removeGroup(draft, group.tag), model.groups.indexOf(group))}
	/>
{:else if editing.kind === 'sets'}
	{@const { added, taken } = editing}
	<CatalogDrawer
		{...common}
		listsOnly={added !== undefined}
		{taken}
		bind:touched
		ondone={(ids, target, via) => applySets(added, ids, target, via)}
		onclose={() => {
			// Из правила закрытие набора ничего не отменяет: это сделает само правило.
			if (!added) kept.undo();
			onclose();
		}}
		onnewgroup={(pick) => {
			kept.keep(draft);
			over = { kind: 'group', tag: null, added: pick };
		}}
	/>
	{#if over}
		<!-- Своё «введено» наружу не отдаёт: направление выбирают после отметки набора, окно под ним уже тронуто. -->
		<EditWindow {page} {draft} editing={over} added={kept} touched={false} onclose={() => (over = null)} />
	{/if}
{:else if editing.kind === 'dns'}
	{@const { index } = editing}
	{@const servers = model.dnsServers}
	<DnsServerDrawer
		{servers}
		busy={page.saving}
		{onclose}
		{index}
		bind:touched
		ondone={(server) => apply(putDns(draft, index, server))}
		ondelete={() => index !== null && remove(removeDns(draft, index), ownServers(servers).findIndex((x) => x.index === index))}
	/>
{:else if editing.kind === 'rewrite'}
	{@const { index } = editing}
	<RewriteDrawer
		{model}
		busy={page.saving}
		{onclose}
		{index}
		bind:touched
		ondone={(r) => apply(putRewrite(draft, index, r))}
		ondelete={() => index !== null && remove(removeRewrite(draft, index), index)}
	/>
{:else}
	{@const set = model.ruleSets.find((x) => x.tag === editing.tag) ?? null}
	<ListDrawer
		{...common}
		{set}
		focus={editing.focus}
		bind:touched
		ondone={(edited) => {
			// До закрытия: после него `editing` уже нет.
			const { added } = editing;
			apply(saveList(draft, edited));
			added?.([edited.tag]);
		}}
		ondelete={() => set && remove(removeList(draft, set.tag).draft, model.ruleSets.indexOf(set))}
	/>
{/if}
