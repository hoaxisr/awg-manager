// Разбор пакетов для тестов.

/** Токены строки сигнатуры: [имя, аргумент]. Посторонний текст — ошибка. */
export function tokens(pattern: string): [string, string][] {
	const re = /<(b) 0x((?:[0-9a-f]{2})+)>|<(t)>()|<(r|rc) ([1-9]\d{0,3})>/g;
	if (pattern.replace(re, '') !== '') throw new Error(`unexpected text outside tokens: ${pattern}`);
	return [...pattern.matchAll(re)].map((m) => [m[1] ?? m[3] ?? m[5], m[2] ?? m[4] ?? m[6]]);
}

export const unhex = (hex: string) => new Uint8Array(Buffer.from(hex, 'hex'));

/** Байты пакета, как их отправит туннель: рантайм-токены заменены буквой x. */
export const render = (pattern: string) =>
	Buffer.concat(
		tokens(pattern).map(([tag, arg]) =>
			tag === 'b' ? Buffer.from(arg, 'hex') : Buffer.alloc(tag === 't' ? 4 : Number(arg), 'x'),
		),
	);
