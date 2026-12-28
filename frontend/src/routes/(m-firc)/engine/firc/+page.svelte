<script lang="ts">
	// Маршрутизация FIRC (rust/crates/awgm-mod-firc/BEHAVIOR.md); закладка — в адресе.
	import { goto } from '$app/navigation';
	import { page } from '$app/stores';
	import { Tabs } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { FircFrame } from '$lib/modules/firc';

	const TABS = [
		{ id: 'groups', label: m.m_firc_tab_groups },
		{ id: 'unopened', label: m.m_firc_tab_unopened },
		{ id: 'journal', label: m.m_firc_tab_journal },
		{ id: 'settings', label: m.m_firc_tab_settings },
	];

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
	{#snippet children()}
		<Tabs tabs={TABS.map(({ id, label }) => ({ id, label: label() }))} active={tab} onchange={open} />
		<!-- Содержимое закладок — задачи 5–10 плана; `view.readonly` они получат свойством. -->
		<p class="kv-muted">{m.m_firc_later()}</p>
	{/snippet}
</FircFrame>
