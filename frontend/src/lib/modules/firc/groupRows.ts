// Строки закладки «Группы» и поиск по ним.
import { m } from '$lib/i18n';
import type { RouteRow } from '$lib/components/routing/routeRows';
import type { Group } from './groupTypes';
import { iconsOf } from './listIcons';
import { isSite } from './ruleWords';
import { targetOf, type TargetContext } from './targets';

/** Своё в группе: у своих ответов — имена, с адресами или метками — правила, иначе сайты. */
export function ownNote(group: Group, count: number): string {
	if ([group.interface].flat()[0] === 'hosts') return m.m_firc_count_names({ count });
	const other = group.rules?.some((r) => !isSite(r.type));
	return (other ? m.m_firc_count_rules : m.m_firc_count_sites)({ count });
}

/** «3 списка, 4 своих сайта. Только выбранные: 3». */
export function whatNote(group: Group): string {
	const lists = group.lists?.length ?? 0;
	const rules = group.rules?.length ?? 0;
	const parts = [
		lists === 1 ? m.m_firc_one_list() : lists ? m.m_firc_count_lists({ count: lists }) : '',
		rules ? ownNote(group, rules) : '',
	];
	const what = parts.filter(Boolean).join(', ') || m.m_firc_group_empty();
	const allow = group.devices?.allow?.length ?? 0;
	const deny = group.devices?.deny?.length ?? 0;
	const who = allow ? m.m_firc_only({ count: allow }) : deny ? m.m_firc_except({ count: deny }) : '';
	return who ? `${what}. ${who}` : what;
}

/** По названию и своим сайтам; внутрь готовых списков не заглядывает. */
function matches(group: Group, search: string): boolean {
	const q = search.trim().toLowerCase();
	if (!q) return true;
	if (group.name.toLowerCase().includes(q)) return true;
	return (group.rules ?? []).some((r) => {
		const rule = r.rule.toLowerCase();
		// Сайт с поддоменами находится и по поддомену.
		return rule.includes(q) || (r.type === 'namespace' && q.endsWith(`.${rule}`));
	});
}

export function rowsOf(groups: Group[], ctx: TargetContext, search: string): RouteRow[] {
	return groups.flatMap((group, i) =>
		matches(group, search)
			? [
					{
						key: group.id,
						n: i + 1,
						icons: iconsOf(group),
						title: group.name || m.m_firc_group_unnamed(),
						note: whatNote(group),
						off: !group.enable,
						target: targetOf(group, ctx),
					},
				]
			: [],
	);
}
