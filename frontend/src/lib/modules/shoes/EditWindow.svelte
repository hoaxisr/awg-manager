<script lang="ts" module>
	/** Открытое окно правки. `tag`/`index` `null` — новое. */
	export type Editing =
		| { kind: 'group'; tag: string | null }
		| { kind: 'list'; tag: string | null; focus?: 'via'; added?: (tags: string[]) => void };
</script>

<script lang="ts">
	// Окна правки экрана: берут из черновика и кладут в него же функциями модели.
	import GroupDrawer from './GroupDrawer.svelte';
	import ListDrawer from './ListDrawer.svelte';
	import { putGroup, removeGroup, removeList, saveList, type Draft } from './model';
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
