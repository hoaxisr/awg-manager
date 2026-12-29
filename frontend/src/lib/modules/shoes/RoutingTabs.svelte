<!-- Закладки страницы: правила, группы, списки и настройки одного черновика. -->
<script lang="ts" module>
	import type { Target } from './api';
	import type { Place } from './model';

	export type Section = Exclude<Place['section'], 'model'>;
	const SECTIONS: readonly Section[] = ['rules', 'groups', 'lists', 'settings'];

	/** Закладка из адреса страницы; незнакомая — «Правила». */
	export const tabOf = (param: string | null): Section => SECTIONS.find((x) => x === param) ?? 'rules';
</script>

<script lang="ts">
	import { Tabs } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { Editing } from './EditWindow.svelte';
	import { cacheErrorText, errorText } from './errors';
	import GroupsSection from './GroupsSection.svelte';
	import ListsSection from './ListsSection.svelte';
	import { moveRule, problems, type Draft } from './model';
	import RulesTable from './RulesTable.svelte';
	import SettingsSection from './SettingsSection.svelte';
	import type { ShoesPage } from './state.svelte';
	import { mode, ruleRow, targetView, warnings } from './view';
	import { PROBLEMS } from './words';

	interface Props {
		page: ShoesPage;
		draft: Draft;
		tab: Section;
		/** Место отказа сохранения. */
		refused: Place | null;
		/** Правило, из которого вернулись. */
		last: number | 'new' | null;
		/** Группа из адреса — к ней и ведёт ссылка. */
		group?: string | null;
		ontab: (tab: Section) => void;
		onrule: (i: number | 'new') => void;
		onedit: (what: Editing) => void;
	}

	let { page, draft, tab, refused, last, group = null, ontab, onrule, onedit }: Props = $props();

	const model = $derived(draft.model);
	const base = $derived(page.base ?? model);
	const listTitle = (tag: string) => page.listTitle(tag);

	const refusal = $derived(refused ? errorText(page.saveError, 'save') : '');
	const errorIn = (section: Section) =>
		refused?.section === section && refused.index !== undefined ? { index: refused.index, text: refusal } : null;

	/** Что в разделе не так: не даст сохранить, уже отказано или не даст запуститься без интернета. */
	function wrong(section: Section): string {
		if (refused?.section === section) return refusal;
		const problem = problems(model).find((p) => p.place.section === section);
		if (problem) return PROBLEMS[problem.kind]();
		const cache = section === 'settings' && model.ruleCacheDir !== null ? page.state?.ruleCacheError : null;
		return cache ? cacheErrorText(cache, listTitle) : '';
	}

	const tabs = $derived(
		(
			[
				{ id: 'rules', label: m.m_shoes_rules_title(), badge: model.rules.length },
				{ id: 'groups', label: m.m_shoes_target_groups(), badge: model.groups.length },
				{ id: 'lists', label: m.m_shoes_lists_title(), badge: model.ruleSets.length },
				{ id: 'settings', label: m.m_shoes_settings_title() },
			] as const
		).map((t) => {
			const badgeLabel = wrong(t.id);
			return badgeLabel ? { ...t, badge: '!', badgeTone: 'warning' as const, badgeLabel } : t;
		}),
	);

	const setFallback = (fallback: Target) => page.edit({ ...draft, model: { ...model, fallback } });

	const view = $derived([page.state, page.nodes, page.tunnels] as const);
	const unrouted = $derived(page.state && page.noted ? warnings(page.state, page.noted).unroutedByRow : new Map<number, never>());
</script>

<Tabs {tabs} active={tab} onchange={(id) => ontab(tabOf(id))} />

{#if tab === 'rules'}
	<RulesTable
		{draft}
		rows={model.rules.map((r) => ruleRow(r, model, ...view))}
		fallback={targetView(model.fallback, model, ...view)}
		state={page.state}
		tunnels={page.tunnels}
		live={page.state !== null && mode(page.state) === 'on'}
		{unrouted}
		{listTitle}
		error={refused?.section === 'rules' ? { row: refused.index ?? null, text: refusal } : null}
		focus={last}
		onmove={(i, to) => page.edit(moveRule(draft, i, to))}
		onopen={onrule}
		onfallback={setFallback}
		onnewgroup={() => onedit({ kind: 'group', tag: null, added: (group) => setFallback({ group }) })}
	/>
{:else if tab === 'groups'}
	<GroupsSection
		{model}
		state={page.state}
		nodes={page.nodes}
		tunnels={page.tunnels}
		choosing={page.choosing}
		chooseError={page.chooseError}
		error={errorIn('groups')}
		focus={group}
		onopen={(tag) => onedit({ kind: 'group', tag })}
		onchoose={(group, tunnel) => page.choose(group, tunnel)}
	/>
{:else if tab === 'lists'}
	<ListsSection
		{draft}
		{base}
		state={page.state}
		tunnels={page.tunnels}
		error={errorIn('lists')}
		onopen={(tag) => onedit({ kind: 'list', tag })}
		onsets={() => onedit({ kind: 'sets' })}
	/>
{:else}
	<SettingsSection
		{draft}
		{base}
		state={page.state}
		{listTitle}
		error={refused?.section === 'settings' ? { place: refused, text: refusal } : null}
		onedit={(d) => page.edit(d)}
		onopen={(kind, index) => onedit({ kind, index })}
	/>
{/if}
