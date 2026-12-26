// Сборка пакетов в сетевом порядке байт. Случайность — только getRandomValues:
// он есть и по обычному HTTP, по которому открывают панель.

export function cat(...parts: ArrayLike<number>[]): Uint8Array {
	const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
	let at = 0;
	for (const p of parts) {
		out.set(p, at);
		at += p.length;
	}
	return out;
}

export const u16 = (v: number) => [(v >>> 8) & 255, v & 255];
export const u32 = (v: number) => [...u16(v >>> 16), ...u16(v)];
export const u16s = (values: number[]) => values.flatMap(u16);
/** RFC 9000 §16; значений от 2^30 в пакетах нет. */
export const varint = (v: number) =>
	v < 0x40 ? [v] : v < 0x4000 ? u16(v | 0x4000) : u32(v | 0x80000000);

export const utf8 = (s: string) => new TextEncoder().encode(s);
export const toHex = (b: Uint8Array) => Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('');
/** Один токен `<b 0x…>`. */
export const tokB = (b: Uint8Array) => `<b 0x${toHex(b)}>`;

export const randomBytes = (n: number) => crypto.getRandomValues(new Uint8Array(n));
/** Целое из [0, n), n ≤ 2^32; перекос остатка для выбора из таблиц несуществен. */
export const randomInt = (n: number) => crypto.getRandomValues(new Uint32Array(1))[0] % n;
export const pick = <T>(items: readonly T[]) => items[randomInt(items.length)];
