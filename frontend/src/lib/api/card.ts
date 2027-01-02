// Карточка модуля на «Обзоре»: запрос и проверка ответа (awgm-proto/src/card.rs). Ядро ответ не
// разбирает, поэтому чужому здесь не верят: только текст и ссылки на свои страницы.
import { pathIn } from '$lib/utils/pathIn';
import { ApiError, coreFetch } from './core';
import type { L10n } from './coreModules';
import { m } from '$lib/i18n';

export type CardTone = 'ok' | 'warn' | 'err' | 'off';

export interface CardRow {
	label: string;
	value: string;
	tone?: CardTone;
	href?: string;
}

const ROWS_MAX = 8;
const TEXT_MAX = 128;
const BODY_MAX = 16 * 1024;
const TIMEOUT_MS = 5000;
const TONES: ReadonlySet<unknown> = new Set<CardTone>(['ok', 'warn', 'err', 'off']);

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v);

function text(v: unknown, locale: keyof L10n): string | null {
	const s = isObject(v) && typeof v.ru === 'string' && typeof v.en === 'string' ? v[locale] : v;
	if (typeof s !== 'string') return null;
	// По символам, а не по code unit: половина пары осталась бы в конце.
	const chars = Array.from(s);
	return chars.length > TEXT_MAX ? `${chars.slice(0, TEXT_MAX - 1).join('')}…` : s;
}

/** Обратная черта и управляющие браузер превращает в `/` или выбрасывает — из них получается другой адрес. */
const TRICKS = /\.\.|%2e|[\\\u0000- ]/i;

function link(name: string, thirdParty: boolean, href: unknown): string | undefined {
	if (typeof href !== 'string' || TRICKS.test(href)) return undefined;
	if (thirdParty) {
		return pathIn(`/x/${name}`, href) !== undefined && !/[%?#]/.test(href) ? href : undefined;
	}
	return href.startsWith('/') && !href.startsWith('//') && !/^\/api(\/|$)/.test(href) ? href : undefined;
}

/** Строки карточки; `null` — негодный ответ. */
export function readCard(name: string, thirdParty: boolean, raw: unknown, locale: keyof L10n): CardRow[] | null {
	if (!isObject(raw) || !Array.isArray(raw.rows)) return null;
	const rows: CardRow[] = [];
	for (const row of raw.rows.slice(0, ROWS_MAX) as unknown[]) {
		if (!isObject(row)) return null;
		const label = text(row.label, locale);
		const value = text(row.value, locale);
		if (label === null || value === null) return null;
		const tone = TONES.has(row.tone) ? (row.tone as CardTone) : undefined;
		rows.push({ label, value, tone, href: link(name, thirdParty, row.href) });
	}
	return rows;
}

/** Ответ модуля как есть: тело не больше 16 КиБ, срок — 5 с. */
export async function fetchCard(name: string): Promise<unknown> {
	// Свой таймер, а не AbortSignal.timeout: тому подменные часы тестов не указ.
	const limit = new AbortController();
	const timer = setTimeout(() => limit.abort(), TIMEOUT_MS);
	try {
		return await coreFetch(`/api/m/${encodeURIComponent(name)}/card`, { maxBytes: BODY_MAX, signal: limit.signal });
	} catch (e) {
		if (limit.signal.aborted) throw new Error(m.overview_card_timeout());
		// Успех, который не разобрался или не уместился.
		if (e instanceof ApiError && e.code === 'bad_response' && e.status === 200) throw new Error(m.overview_card_invalid());
		throw e;
	} finally {
		clearTimeout(timer);
	}
}
