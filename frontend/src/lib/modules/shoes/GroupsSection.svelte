<script lang="ts">
	// Группы туннелей: карточками, каждая — со своими туннелями.
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import SectionBar from '$lib/components/routing/SectionBar.svelte';
	import type { CoreTunnel, Model, Nodes, ShoesState } from './api';
	import { errorText } from './errors';
	import GroupCard from './GroupCard.svelte';

	interface Props {
		model: Model;
		state: ShoesState | null;
		nodes: Nodes | null;
		tunnels: CoreTunnel[] | null;
		/** Группа, в которой туннель меняется прямо сейчас. */
		choosing: string | null;
		chooseError: { group: string; error: unknown } | null;
		/** Отказ сохранения: номер группы и слова. */
		error?: { index: number; text: string } | null;
		/** Группа, к которой пришли по ссылке. */
		focus?: string | null;
		/** `null` — новая. */
		onopen: (tag: string | null) => void;
		onchoose: (group: string, tunnel: string) => void;
	}

	let { model, state, nodes, tunnels, choosing, chooseError, error = null, focus = null, onopen, onchoose }: Props = $props();
</script>

<div id="rows-group">
	<SectionBar text={m.m_shoes_groups_desc()}>
		<Button size="md" variant="primary" onclick={() => onopen(null)}>{m.m_shoes_group_add()}</Button>
	</SectionBar>
	<div class="grid">
		{#each model.groups as group, i (group.tag)}
			<GroupCard
				{group}
				focused={group.tag === focus}
				{state}
				{nodes}
				{tunnels}
				waiting={choosing !== null && choosing !== group.tag}
				error={error?.index === i ? error.text : ''}
				refusal={chooseError?.group === group.tag ? errorText(chooseError.error, 'select') : ''}
				onopen={() => onopen(group.tag)}
				onchoose={(tunnel) => onchoose(group.tag, tunnel)}
			/>
		{/each}
	</div>
</div>

<style>
	.grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(min(280px, 100%), 1fr));
		align-items: start;
		gap: 12px;
	}
</style>
