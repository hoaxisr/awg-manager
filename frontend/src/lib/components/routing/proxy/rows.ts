// Строки карточки прокси, одинаковые у движков.
import { m } from '$lib/i18n';
import type { StatusDotVariant } from '$lib/components/ui';

export interface ProxyRow {
	dot?: StatusDotVariant;
	/** Без него строка — одна приглушённая подпись. */
	title?: string;
	note?: string;
}

export interface ProxyUse {
	title: string;
	href: string;
}

/** Узел, по которому идёт трафик. Скорости у движка может не быть. */
export function nodeRow(name: string, ms?: number | null, mbps?: number): ProxyRow {
	const note = [
		ms != null ? m.m_proxy_ms({ ms: Math.round(ms) }) : '',
		mbps ? m.m_proxy_mbps({ mbps: Math.round(mbps) }) : '',
	].filter(Boolean);
	return { dot: 'success', title: name, note: note.join(', ') || undefined };
}

export const moreNodes = (count: number): ProxyRow => ({ note: m.m_proxy_reserve({ count }) });
