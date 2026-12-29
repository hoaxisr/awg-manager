// Строки «Что сработало»: имя и протокол, способ словами и то, что с именем не так.
import { COMMON_ICON, isIcon } from '$lib/components/ui/entityIcons';
import { m } from '$lib/i18n';
import type { MemoryRow, Strategy, StrategyProto } from './desyncTypes';
import { wordsOf } from './strategyWords';

export interface Line {
	key: string;
	proto: StrategyProto;
	icon: string;
	note: string;
	bad: boolean;
	wins: number;
	losses: number;
	at: number;
}

/** Значок по второму уровню имени: `web.telegram.org` → `telegram`. */
export function iconOfHost(host: string): string {
	const name = host === 't.me' || host.endsWith('.t.me') ? 'telegram' : (host.split('.').at(-2) ?? '');
	return name !== COMMON_ICON && isIcon(name) ? name : 'globe';
}

function noteOf(r: MemoryRow, strategies: Strategy[], fallback: string | undefined): Pick<Line, 'note' | 'bad'> {
	const via = r.via === 'fallback' && fallback;
	if (r.learning) return { note: via ? m.m_firc_row_learning_via({ name: via }) : m.m_firc_row_learning(), bad: false };
	if (r.closed) return { note: m.m_firc_row_closed(), bad: false };
	if (r.pinned === '') return { note: m.m_firc_row_pinned_differ(), bad: true };
	// Закреплённый правилом ведёт и без побед: «не найден» о нём неверно.
	if (!r.wins && !r.pinned) {
		if (via) return { note: m.m_firc_row_lost_via({ name: via }), bad: true };
		return { note: m.m_firc_row_lost(), bad: true };
	}
	const way = wordsOf(r.pinned || r.strategy || 'none', strategies);
	if (via) return { note: m.m_firc_row_way_via({ way, name: via }), bad: false };
	return { note: r.pinned ? m.m_firc_row_pinned({ way }) : way, bad: false };
}

/** Последние — сверху: полный ответ `fircd` приходит без порядка. */
export function rowsOf(rows: MemoryRow[], strategies: Strategy[], fallback: string | undefined, query: string): Line[] {
	const q = query.trim().toLowerCase();
	return rows
		.filter((r) => r.key.includes(q))
		.sort((a, b) => b.at - a.at)
		.map((r) => ({ key: r.key, proto: r.proto, icon: iconOfHost(r.key), ...noteOf(r, strategies, fallback), wins: r.wins, losses: r.losses, at: r.at }));
}
