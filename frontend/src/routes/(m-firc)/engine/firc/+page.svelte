<script lang="ts">
	// Маршрутизация FIRC (rust/crates/awgm-mod-firc/BEHAVIOR.md); закладка — в адресе.
	import { goto } from '$app/navigation';
	import { page } from '$app/stores';
	import { untrack } from 'svelte';
	import { LeaveGuard, Tabs } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { FircFrame } from '$lib/modules/firc';
	import { GroupsStore } from '$lib/modules/firc/groups.svelte';
	import GroupsTab from '$lib/modules/firc/GroupsTab.svelte';
	import { SettingsDraft } from '$lib/modules/firc/settingsDraft.svelte';
	import SettingsTab from '$lib/modules/firc/SettingsTab.svelte';

	const TABS = [
		{ id: 'groups', label: m.m_firc_tab_groups },
		{ id: 'unopened', label: m.m_firc_tab_unopened },
		{ id: 'journal', label: m.m_firc_tab_journal },
		{ id: 'settings', label: m.m_firc_tab_settings },
	];

	const groups = new GroupsStore();
	/** Здесь, а не в закладке: переход между закладками правки не теряет. */
	const settings = new SettingsDraft();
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
	{#snippet children(view, frame)}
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
			<GroupsTab store={groups} on={view.on} readonly={view.readonly} />
		{:else if tab === 'settings'}
			<SettingsTab
				draft={settings}
				on={view.on}
				readonly={view.readonly}
				busy={frame.busy !== null || (frame.status?.op.busy ?? false)}
				onrestart={() => void frame.act('restart')}
			/>
		{:else}
			<!-- Содержимое закладок — задачи 8 и 9 плана; `view.readonly` они получат свойством. -->
			<p class="kv-muted">{m.m_firc_later()}</p>
		{/if}
	{/snippet}
</FircFrame>

<LeaveGuard dirty={settings.dirty} text={m.m_firc_set_leave()} ondiscard={settings.cancel} />
