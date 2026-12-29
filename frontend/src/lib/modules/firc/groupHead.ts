// Строка под названием группы: работает ли она, и почему нет.
import { m } from '$lib/i18n';
import type { Group } from './groupTypes';
import { BROKEN } from './targets';
import { tunnelsOf } from './targetChoice';

const WHY: Partial<Record<NonNullable<Group['liveReason']>, () => string>> = {
	'no-interface': m.m_firc_why_tunnel,
	'tunnel-down': m.m_firc_why_tunnel,
	'dns-down': m.m_firc_why_dns,
	'not-enabled': m.m_firc_why_not_enabled,
	'not-written': m.m_firc_why_not_written,
};

export interface GroupHead {
	badge?: { state: 'ok' | 'warn' | 'err'; text: string };
	why: string;
}

/** Группа идёт через запасной туннель: её можно вернуть на первый. */
export const onBackup = (g: Group) => g.enable && tunnelsOf(g).length > 1 && g.active !== undefined && g.active !== tunnelsOf(g)[0];

export function headOf(group: Group): GroupHead {
	if (!group.enable) return { why: '' };
	const broken = group.liveReason && BROKEN[group.liveReason];
	if (broken) {
		const badge = { state: broken.dot === 'error' ? ('err' as const) : ('warn' as const), text: broken.note() };
		return { badge, why: WHY[group.liveReason!]?.() ?? '' };
	}
	if (onBackup(group)) return { badge: { state: 'warn', text: m.m_firc_backup() }, why: '' };
	return { badge: group.live ? { state: 'ok', text: m.m_firc_state_working() } : undefined, why: '' };
}
