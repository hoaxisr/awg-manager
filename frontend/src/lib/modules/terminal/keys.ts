// Клавиши ряда на телефоне (B35) — байты, которые послала бы клавиатура.

const FIXED = { Esc: '\x1b', Tab: '\t', '/': '/' };
const ARROWS = { Up: 'A', Down: 'B', Right: 'C', Left: 'D' };

/** `appCursor` — режим DECCKM: его включают полноэкранные программы. */
export function keyBytes(k: 'Esc' | 'Tab' | '/' | 'Left' | 'Down' | 'Up' | 'Right', appCursor: boolean): string {
	return k in FIXED ? FIXED[k as keyof typeof FIXED] : (appCursor ? '\x1bO' : '\x1b[') + ARROWS[k as keyof typeof ARROWS];
}

/** Клавиши с кодами Ctrl в раскладке ЙЦУКЕН и те же клавиши в латинской. */
const CYRILLIC = 'йцукенгшщзхъфывапролдячсмить';
const LATIN = 'qwertyuiop[]asdfghjklzxcvbnm';

/** Ctrl+знак, раскладка не важна; `null` — такого сочетания у терминала нет. */
export function withCtrl(ch: string): string | null {
	const key = (ch.length === 1 && LATIN[CYRILLIC.indexOf(ch.toLowerCase())]) || ch;
	return /^[a-z@[\\\]^_]$/i.test(key) ? String.fromCharCode(key.charCodeAt(0) & 0x1f) : null;
}
