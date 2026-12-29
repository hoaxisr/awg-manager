// Что вводят в окнах способов и как это проверить до отправки (проверки `fircd`).
export const SITES_MAX = 5;
export const FILE_MAX = 8192;
/** Пределы `fircd`: своих способов всего и из них для QUIC. */
const OWN_MAX = 64;
const OWN_QUIC_MAX = 21;
const HOST = /^(?=.{1,253}$)([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+(?!\d+$)[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/;
const NAME = /^[a-z0-9][a-z0-9_-]{0,31}$/;

/** Имя сайта из набранного адреса; пусто — это не сайт. */
export function siteOf(typed: string): string {
	const text = typed.trim();
	try {
		const host = new URL(text.includes('://') ? text : `https://${text}`).hostname.replace(/\.$/, '');
		return HOST.test(host) ? host : '';
	} catch {
		return '';
	}
}

/** До пяти разных сайтов через пробел или запятую; `null` — что-то из набранного не сайт или их больше. */
export function sitesOf(typed: string): string[] | null {
	const sites = typed.split(/[\s,;]+/).filter(Boolean).map(siteOf);
	const unique = [...new Set(sites)];
	return unique.length && unique.length <= SITES_MAX && !unique.includes('') ? unique : null;
}

export const isName = (name: string) => NAME.test(name);

/** Имена годятся и не повторяются. */
export const namesFit = (names: string[]) => names.every(isName) && new Set(names).size === names.length;

export interface Room {
	free: number;
	freeQuic: number;
}

/** Сколько ещё примет `fircd`, когда вставку он не разбирал. */
export function roomOf(strategies: { kind: string; proto?: string; code?: string }[]): Room {
	const own = strategies.filter((s) => s.kind === 'user' && !s.code);
	const free = Math.max(OWN_MAX - own.length, 0);
	return { free, freeQuic: Math.min(free, Math.max(OWN_QUIC_MAX - own.filter((s) => s.proto === 'quic').length, 0)) };
}

/** Сколько из выбранных лишние. */
export const overRoom = (count: number, quic: number, room: Room) => Math.max(count - room.free, quic - room.freeQuic, 0);

/** Имя файла, которое примет `fircd` (`dsy_file_name_ok`). */
export const isFileName = (name: string) => /^(?!\.|0x)[A-Za-z0-9._-]{1,64}$/.test(name) && name !== 'reasm_data';

/** Содержимое файла для `fircd`; `null` — не тот размер. */
export async function fileData(file: Blob): Promise<string | null> {
	if (file.size < 1 || file.size > FILE_MAX) return null;
	const bytes = new Uint8Array(await file.arrayBuffer());
	return btoa(Array.from(bytes, (b) => String.fromCharCode(b)).join(''));
}
