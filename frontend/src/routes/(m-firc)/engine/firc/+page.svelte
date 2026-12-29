<script lang="ts">
	// Маршрутизация FIRC (rust/crates/awgm-mod-firc/BEHAVIOR.md); закладка — в адресе.
	import { goto } from '$app/navigation';
	import { page } from '$app/stores';
	import { untrack } from 'svelte';
	import { Tabs } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { FircFrame } from '$lib/modules/firc';
	import { GroupsStore } from '$lib/modules/firc/groups.svelte';
	import GroupsTab from '$lib/modules/firc/GroupsTab.svelte';

	const TABS = [
		{ id: 'groups', label: m.m_firc_tab_groups },
		{ id: 'unopened', label: m.m_firc_tab_unopened },
		{ id: 'journal', label: m.m_firc_tab_journal },
		{ id: 'settings', label: m.m_firc_tab_settings },
	];

	const groups = new GroupsStore();
	/** Читаются и на других закладках: их число — на самой закладке. */
	const run = () => untrack(() => groups.start());

	/** Незнакомое значение — первая закладка. */
	const tab = $derived(TABS.find((t) => t.id === $page.url.searchParams.get('tab'))?.id ?? TABS[0].id);
	const open = (id: string) =>
		void goto(id === TABS[0].id ? '/engine/firc' : `/engine/firc?tab=${id}`, {
			replaceState: true,
			keepFocus: true,
			noScroll: true,
		});
</script>

<FircFrame bar description={m.m_firc_desc()}>
	{#snippet children(view)}
		{#if view.on}<span hidden {@attach run}></span>{/if}
		<Tabs
			tabs={TABS.map(({ id, label }) => ({
				id,
				label: label(),
				badge: id === 'groups' && view.on ? groups.groups?.length || undefined : undefined,
			}))}
			active={tab}
			onchange={open}
		/>
		{#if tab === 'groups'}
			<GroupsTab store={groups} on={view.on} readonly={view.readonly} onopen={(id) => void goto(`/engine/firc/groups/${id}`)} />
		{:else}
			<!-- Содержимое закладок — задачи 8–10 плана; `view.readonly` они получат свойством. -->
			<p class="kv-muted">{m.m_firc_later()}</p>
		{/if}
	{/snippet}
</FircFrame>
