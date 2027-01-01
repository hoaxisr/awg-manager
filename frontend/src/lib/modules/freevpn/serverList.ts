// Строки окна «Выбор сервера» из находок поиска. Без Svelte и запросов.
import { formatMs } from '$lib/utils/format';
import { cityVia, placeLabel } from './places';
import type { Hit } from './scanApi';

export interface ServerRow {
	endpoint: string;
	colo: string;
	place: string;
	ping: string;
	/** Сервер, на котором подключение стоит сейчас. */
	current: boolean;
	noTelegram: boolean;
}

export function serverRows(hits: Hit[], endpoint: string, locale: string): ServerRow[] {
	return hits.map((h) => ({
		endpoint: h.endpoint,
		colo: h.colo,
		place: placeLabel(h.colo, locale) || h.endpoint,
		ping: formatMs(h.pingMs),
		current: h.endpoint === endpoint,
		noTelegram: !h.tgOk,
	}));
}

/** «Москву и Петербург» — пропускаемые города; вне таблицы — код. */
export function skippedText(codes: string[], locale: string): string {
	return new Intl.ListFormat(locale, { type: 'conjunction' }).format(codes.map((c) => cityVia(c, locale) || c));
}
