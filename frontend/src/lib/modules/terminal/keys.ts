// Клавиши ряда на телефоне (B35) — байты, которые послала бы клавиатура.

const FIXED = { Esc: '\x1b', Tab: '\t', '/': '/' };
const ARROWS = { Up: 'A', Down: 'B', Right: 'C', Left: 'D' };

/** `appCursor` — режим DECCKM: его включают полноэкранные программы. */
export function keyBytes(k: 'Esc' | 'Tab' | '/' | 'Left' | 'Down' | 'Up' | 'Right', appCursor: boolean): string {
	return k in FIXED ? FIXED[k as keyof typeof FIXED] : (appCursor ? '\x1bO' : '\x1b[') + ARROWS[k as keyof typeof ARROWS];
}

/** Ctrl+знак; `null` — такого сочетания у терминала нет. */
export function withCtrl(ch: string): string | null {
	return /^[a-z@[\\\]^_]$/i.test(ch) ? String.fromCharCode(ch.charCodeAt(0) & 0x1f) : null;
}
