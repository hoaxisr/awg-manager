<script lang="ts">
	// Маршрутизация FIRC (rust/crates/awgm-mod-firc/BEHAVIOR.md); закладка — в адресе.
	import { goto } from '$app/navigation';
	import { page } from '$app/stores';
	import { untrack } from 'svelte';
	import { LeaveGuard, Tabs } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { FircFrame } from '$lib/modules/firc';
	import { AutolistStore } from '$lib/modules/firc/autolist.svelte';
	import { GroupsStore } from '$lib/modules/firc/groups.svelte';
	import GroupsTab from '$lib/modules/firc/GroupsTab.svelte';
	import JournalTab from '$lib/modules/firc/JournalTab.svelte';
	import { SettingsDraft } from '$lib/modules/firc/settingsDraft.svelte';
	import SettingsTab from '$lib/modules/firc/SettingsTab.svelte';
	import { badgeCount } from '$lib/modules/firc/unopenedRows';
	import UnopenedTab from '$lib/modules/firc/UnopenedTab.svelte';

	const TABS = [
		{ id: 'groups', label: m.m_firc_tab_groups },
		{ id: 'unopened', label: m.m_firc_tab_unopened },
		{ id: 'journal', label: m.m_firc_tab_journal },
		{ id: 'settings', label: m.m_firc_tab_settings },
	];

	const groups = new GroupsStore();
	/** Здесь, а не в закладке: переход между закладками правки не теряет. */
	const settings = new SettingsDraft();
	const autolist = new AutolistStore(groups.load);
	/** Читаются и на других закладках: их числа — на самих закладках. */
	const run = () =>
		untrack(() => {
			const stops = [groups.start(), autolist.start()];
			return () => stops.forEach((stop) => stop());
		});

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
				badge: view.on
					? (id === 'groups' ? groups.groups?.length : id === 'unopened' ? badgeCount(autolist.state) : 0) || undefined
					: undefined,
			}))}
			active={tab}
			onchange={open}
		/>
		{#if tab === 'groups'}
			<GroupsTab store={groups} on={view.on} readonly={view.readonly} onopen={(id) => void goto(`/engine/firc/groups/${id}`)} />
		{:else if tab === 'unopened'}
			<UnopenedTab store={autolist} groups={groups.groups ?? []} on={view.on} readonly={view.readonly} />
		{:else if tab === 'settings'}
			<SettingsTab
				draft={settings}
				on={view.on}
				readonly={view.readonly}
				busy={frame.busy !== null || (frame.status?.op.busy ?? false)}
				onrestart={() => void frame.act('restart')}
			/>
		{:else if tab === 'journal'}
			<JournalTab
				view={$page.url.searchParams.get('view')}
				onview={(next) => void goto(`/engine/firc?tab=journal&view=${next}`, { replaceState: true, keepFocus: true, noScroll: true })}
				groups={groups.groups ?? []}
				tunnels={groups.tunnels}
				hosts={autolist.hosts}
				changed={groups.load}
				on={view.on}
				readonly={view.readonly}
			/>
		{/if}
	{/snippet}
</FircFrame>

<LeaveGuard dirty={settings.dirty} text={m.m_firc_set_leave()} ondiscard={settings.cancel} />
