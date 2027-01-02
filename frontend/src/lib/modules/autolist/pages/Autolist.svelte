<!-- «Автосписок»: находит сайты, которые не открываются напрямую, и ведёт их список; отправляет их Shoes. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { LoadError, LoadingSpinner, PageContainer, PageHeader } from '$lib/components/layout';
	import EngineBar from '$lib/components/routing/EngineBar.svelte';
	import { LeaveGuard, Tabs } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { Draft } from '$lib/utils/draft.svelte';
	import { notifyToggleFailure } from '$lib/utils/failure';
	import { Request } from '$lib/utils/request.svelte';
	import Added from '../Added.svelte';
	import First from '../First.svelte';
	import FoundTab from '../FoundTab.svelte';
	import Settings from '../Settings.svelte';
	import { AutolistPage, type Fields } from '../state.svelte';
	import Trouble from '../Trouble.svelte';

	const page = new AutolistPage();
	/** Здесь, а не в «Настройках»: смена закладки набранного не теряет. */
	const draft = new Draft<Fields>(() => page.fields);
	const starting = new Request();
	const toggling = new Request();
	let tab = $state('found');
	onMount(() => page.start());

	const s = $derived(page.state.data);
	const lists = $derived(page.lists);
	/** Правило уже поставлено, а поиск ещё включается или не включился: вид прежний, с отказом. */
	const first = $derived(starting.busy || starting.error !== null || page.first);
	const tabs = $derived([
		{ id: 'found', label: m.m_autolist_tab_found(), badge: s?.found.length || undefined },
		{ id: 'added', label: m.m_autolist_tab_added(), badge: s?.added || undefined },
		{ id: 'settings', label: m.m_autolist_tab_settings() },
	]);
	const badge = $derived.by(() => {
		if (!s?.enabled) return undefined;
		if (s.problem) return { state: 'err' as const, text: m.m_autolist_state_failed() };
		return s.watching ? { state: 'ok' as const, text: m.m_autolist_state_on() } : { state: 'warn' as const, text: m.m_autolist_state_waiting() };
	});

	async function toggle(enabled: boolean) {
		if (!(await toggling.run(() => page.set({ enabled }))) && toggling.error) notifyToggleFailure(m.m_autolist_toggle(), enabled, toggling.error);
	}
</script>

<PageContainer>
	<PageHeader description={m.m_autolist_desc()} />
	{#if page.state.error}
		<LoadError title={m.m_autolist_load_failed()} error={page.state.error} onretry={() => page.refresh()} />
	{/if}
	{#if s?.shoes === 'absent'}
		<Trouble state={s} choosing={false} />
	{:else if s && first !== null}
		{#if first}
			<div class="first">
				<Trouble state={s} choosing />
				{#if draft.form}<First {page} form={draft.form} request={starting} />{/if}
			</div>
		{:else}
			<EngineBar on={s.enabled} title={s.enabled ? m.m_autolist_on() : m.m_autolist_off()} label={m.m_autolist_toggle()} {badge} busy={toggling.busy} ontoggle={(on) => void toggle(on)} />
			<Trouble state={s} choosing={tab === 'settings'} />
			<div class="tabs"><Tabs {tabs} active={tab} onchange={(id) => (tab = id)} urlParam="tab" /></div>
			{#if tab === 'found'}
				<FoundTab {page} state={s} />
			{:else if tab === 'settings'}
				{#if draft.form}<Settings {page} {draft} />{/if}
			{:else if lists.data}
				<Added {page} sites={lists.data.added} />
			{:else if lists.error}
				<LoadError title={m.m_autolist_lists_failed()} error={lists.error} onretry={() => lists.reload()} />
			{/if}
		{/if}
	{:else if !page.state.error}
		<LoadingSpinner />
	{/if}
</PageContainer>
<LeaveGuard dirty={draft.dirty && !first} text={m.editor_discard_message()} cancelLabel={m.routing_page_stay()} ondiscard={draft.discard} />

<style>
	.tabs {
		margin-top: 18px;
	}

	.first {
		display: grid;
		gap: 12px;
	}
</style>
