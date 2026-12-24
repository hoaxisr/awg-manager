<script lang="ts" module>
	/** Открытое окно правки. `tag` или `index` `null` — новое. */
	export type Editing =
		| { kind: 'group'; tag: string | null }
		| { kind: 'list'; tag: string | null; focus?: 'via'; added?: (tags: string[]) => void }
		| { kind: 'rewrite'; index: number | null };
</script>

<script lang="ts">
	// Окна правки экрана: берут из черновика и кладут в него же функциями модели.
	import GroupDrawer from './GroupDrawer.svelte';
	import ListDrawer from './ListDrawer.svelte';
	import { putGroup, putRewrite, removeGroup, removeList, removeRewrite, saveList, type Draft } from './model';
	import RewriteDrawer from './RewriteDrawer.svelte';
	import type { ShoesPage } from './state.svelte';

	interface Props {
		page: ShoesPage;
		draft: Draft;
		editing: Editing;
		touched: boolean;
		onclose: () => void;
	}

	let { page, draft, editing, touched = $bindable(), onclose }: Props = $props();

	const model = $derived(draft.model);
	const common = $derived({ model, state: page.state, tunnels: page.tunnels, busy: page.saving, onclose });

	function apply(next: Draft | null) {
		if (next) page.edit(next);
		onclose();
	}
</script>

{#if editing.kind === 'group'}
	{@const group = model.groups.find((g) => g.tag === editing.tag) ?? null}
	<GroupDrawer
		{...common}
		{group}
		bind:touched
		ondone={(g) => apply(putGroup(draft, g))}
		ondelete={() => apply(group && removeGroup(draft, group.tag))}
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
		ondelete={() => apply(index === null ? null : removeRewrite(draft, index))}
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
		ondelete={() => apply(set && removeList(draft, set.tag).draft)}
	/>
{/if}
