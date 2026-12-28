// Маскировка из текста `.conf`: только секция [Interface], разбор строк — как у ядра
// (rust/crates/awgm-core/src/tunnel/parse.rs). Прочее из файла не берётся.
import type { RouterAsc } from '$lib/api/routerTunnels';

const NUMBERS = ['jc', 'jmin', 'jmax', 's1', 's2', 's3', 's4'] as const;
const TEXTS = ['h1', 'h2', 'h3', 'h4', 'i1', 'i2', 'i3', 'i4', 'i5'] as const;

export const emptyAsc = (): RouterAsc =>
	Object.fromEntries([...NUMBERS.map((k) => [k, 0]), ...TEXTS.map((k) => [k, ''])]) as RouterAsc;

/** `null` — маскировки в файле нет. */
export function confAsc(text: string): RouterAsc | null {
	const asc = emptyAsc();
	let inside = false;
	let found = false;
	for (const raw of text.replace(/^﻿/, '').split('\n')) {
		const line = raw.split('#')[0].trim();
		if (line.startsWith('[')) {
			inside = line.toLowerCase() === '[interface]';
			continue;
		}
		const eq = line.indexOf('=');
		if (!inside || eq < 0) continue;
		const key = line.slice(0, eq).trim().toLowerCase();
		const value = line.slice(eq + 1).trim();
		const num = NUMBERS.find((k) => k === key);
		const str = TEXTS.find((k) => k === key);
		if (num && /^[+-]?\d+$/.test(value)) asc[num] = Number(value);
		else if (str) asc[str] = value;
		else continue;
		found = true;
	}
	return found ? asc : null;
}
