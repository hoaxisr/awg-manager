// Слова строки правила: что, куда и через какой туннель сейчас.
import { m } from '$lib/i18n';
import type { RuleRow, TargetView, TunnelView } from './view';
import { kindOf } from './model';
import { delayText, useNote } from './words';

const ONE = { sites: m.m_shoes_one_site, lists: m.m_shoes_col_list, nets: m.common_address };
const MANY = { sites: m.m_shoes_count_sites, lists: m.m_shoes_count_lists, nets: m.m_shoes_count_nets };

/** Число сайтов автосписка; об удалённом компоненте его называет `autolistGone`. */
export const autolistSites = ({ autolist }: RuleRow): string[] => (autolist && !autolist.absent ? [m.m_shoes_count_sites({ count: autolist.sites })] : []);

/** Компонент удалён, а правило ещё ведёт его последний список. */
export const autolistGone = ({ autolist }: RuleRow): string | undefined => (autolist?.absent ? m.m_shoes_autolist_gone({ count: autolist.sites }) : undefined);

export function whatText(row: RuleRow): string {
	if (row.whatKind !== 'none') return row.what.join(', ');
	return row.marks.includes('quic') ? m.m_shoes_rule_all_quic() : m.m_shoes_rule_no_sites();
}

/** Чего перечень не показывает. */
function hidden(row: RuleRow): string[] {
	const parts: string[] = [];
	if (row.others > 0) parts.push(m.m_shoes_rest_more({ count: row.others }));
	if (row.marks.includes('quic') && row.whatKind !== 'none') parts.push(m.m_shoes_mark_quic());
	if (row.marks.includes('sources')) parts.push(m.m_shoes_mark_sources());
	return parts;
}

export function whatNote(row: RuleRow): string {
	const count =
		row.whatKind === 'none' ? [] : row.whatKind === 'autolist' ? autolistSites(row) : [row.count === 1 ? ONE[row.whatKind]() : MANY[row.whatKind]({ count: row.count })];
	return [...count, ...hidden(row)].join(' · ');
}

/** Что в правиле — под его названием. */
export function ruleContent(row: RuleRow): string {
	return [whatText(row), ...autolistSites(row), ...hidden(row)].join(' · ');
}

const LABELS = { direct: m.m_shoes_target_direct, block: m.m_shoes_target_block, none: m.m_shoes_target_none };

export function targetText(t: TargetView): string {
	if (t.kind === 'group') return t.title;
	return t.kind === 'tunnel' ? t.name : LABELS[t.kind]();
}

/** Туннель, через который правило идёт сейчас. */
export function targetNow(t: TargetView): TunnelView | null {
	if (t.kind === 'group') return t.live ? t.now : null;
	return t.kind === 'tunnel' ? t : null;
}

/** `live` — движок отвечает: можно говорить о том, что есть, а не о прошлом. */
export function targetNote(t: TargetView, live: boolean): string {
	const now = targetNow(t);
	if (!now) return '';
	if (t.kind === 'group') return [now.name, useNote(now.use, now.id) ?? delayText(now.delayMs)].filter(Boolean).join(' · ');
	const note = useNote(now.use, now.id);
	if (live && note && kindOf(now.id) === 'iface') return m.m_shoes_iface_sites({ note });
	if (live && now.use === 'starting') return m.m_shoes_tunnel_starting_sites();
	if (live && now.use === 'stopped') return m.m_shoes_tunnel_stopped_sites();
	if (live && now.use === 'failed') return m.m_shoes_tunnel_failed_sites();
	return note ?? (live ? delayText(now.delayMs) : '');
}
