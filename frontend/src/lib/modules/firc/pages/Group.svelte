<script lang="ts">
	// Страница группы FIRC: `/engine/firc/groups/<id>`.
	import { page } from '$app/stores';
	import { untrack } from 'svelte';
	import { LoadError, LoadingSpinner } from '$lib/components/layout';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { FircFrame } from '$lib/modules/firc';
	import { GroupsStore } from '$lib/modules/firc/groups.svelte';
	import GroupView from '$lib/modules/firc/GroupView.svelte';

	const store = new GroupsStore();
	const run = () => untrack(() => store.start());

	const id = $derived($page.params.id ?? '');
	const group = $derived(store.groups?.find((g) => g.id === id));
	const title = $derived(group ? group.name || m.m_firc_group_unnamed() : m.m_firc_col_group());
</script>

<svelte:head><title>{title} - AWG Manager</title></svelte:head>

<FircFrame {title} back={{ href: '/engine/firc', label: m.nav_item_engine() }}>
	{#snippet children(view)}
		{#if !view.on}
			<Plate>{m.m_firc_groups_off()}</Plate>
		{:else}
			<span hidden {@attach run}></span>
			{#if store.error}
				<LoadError title={m.m_firc_groups_load()} error={store.error} onretry={store.load} />
			{/if}
			{#if store.groups}
				{#key id}<GroupView {store} {id} readonly={view.readonly} />{/key}
			{:else if !store.error}
				<LoadingSpinner />
			{/if}
		{/if}
	{/snippet}
</FircFrame>
