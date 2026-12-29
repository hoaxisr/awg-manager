// Расход и срок подписки словами и тоном (пороги — из 2.x, `sub-usage.ts`).
import { formatLocale, m } from '$lib/i18n';
import { formatBytes } from './format';

/** Байты и секунды Unix; `null` — без предела и без срока. */
export interface SubUsage {
	used: number;
	total: number | null;
	expire: number | null;
}

export type UsageTone = 'warning' | 'error' | undefined;

const SOON = 3 * 86400;
const HIGH = 0.9;

export function trafficText({ used, total }: SubUsage): string {
	const done = formatBytes(used, 1);
	return total === null ? m.sub_used_unlimited({ used: done }) : m.sub_used_of({ used: done, total: formatBytes(total, 1) });
}

/** `now` — секунды Unix по часам роутера. */
export function expiryText({ expire }: SubUsage, now: number): string {
	if (expire === null) return m.sub_no_expiry();
	const date = new Date(expire * 1000).toLocaleDateString(formatLocale());
	return expire <= now ? m.sub_expired({ date }) : m.sub_until({ date });
}

export function trafficTone({ used, total }: SubUsage): UsageTone {
	if (total === null) return undefined;
	if (used >= total) return 'error';
	return used >= total * HIGH ? 'warning' : undefined;
}

export function expiryTone({ expire }: SubUsage, now: number): UsageTone {
	if (expire === null) return undefined;
	if (expire <= now) return 'error';
	return expire - now <= SOON ? 'warning' : undefined;
}
