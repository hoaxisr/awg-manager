// Расход подписки: сколько из скольких и до какого дня.
import { m } from '$lib/i18n';
import { formatBytes } from '$lib/utils/format';
import type { SubState } from './tunnelTypes';

export const SOON_S = 3 * 86400;
export const HIGH = 0.9;

export function usageOf(usage: SubState['usage'], nowS: number, locale: string) {
	if (!usage) return undefined;
	const { used, total, expire } = usage;
	const share = total > 0 ? used / total : null;
	const spent = total > 0 ? m.m_firc_sub_used({ used: formatBytes(used, 0, total), total: formatBytes(total, 0) }) : m.m_firc_sub_unlimited({ used: formatBytes(used, 0) });
	const day = () => new Date(expire * 1000).toLocaleDateString(locale, { day: 'numeric', month: 'long' });
	const until = expire <= 0 ? '' : expire <= nowS ? m.m_firc_sub_ended({ date: day() }) : m.m_firc_sub_until({ date: day() });
	const ended = expire > 0 && expire <= nowS;
	const tone =
		ended || (share !== null && share >= 1) ? ('bad' as const) : (share !== null && share >= HIGH) || (expire > 0 && expire - nowS <= SOON_S) ? ('warn' as const) : undefined;
	return { share, text: [spent, until].filter(Boolean).join(', '), tone };
}
