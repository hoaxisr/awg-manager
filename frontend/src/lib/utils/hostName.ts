/** Имя узла в том виде, в каком его примет модуль; `null` — не имя. */
export function hostName(host: string): string | null {
	const name = ascii(host)?.toLowerCase();
	if (!name || name.length > 253) return null;
	const labels = name.split('.');
	// Имя с числом на конце — это адрес: ему место в «Адресах и подсетях».
	if (/^\d+$/.test(labels[labels.length - 1])) return null;
	return labels.every((l) => /^[a-z0-9_-]{1,63}$/.test(l)) ? name : null;
}

/** Имя с буквами не из ASCII — в punycode: другого модуль не принимает. Тире и кавычки URL тоже перевёл бы, поэтому проверка до него. */
export function ascii(host: string): string | null {
	if (/^[\x21-\x7e]*$/.test(host)) return host;
	if (!/^[\p{L}\p{M}\p{N}._\-。]+$/u.test(host)) return null;
	try {
		return new URL(`http://${host}`).hostname;
	} catch {
		return null;
	}
}

/** Домен сайта из того, что вставили: ссылка, `*.имя`, порт и точка на конце — лишнее; `null` — не домен. */
export function siteName(text: string): string | null {
	const host = text
		.replace(/^([a-z][a-z0-9+.-]*:)?\/\//i, '')
		.replace(/[/?#].*$/, '')
		.replace(/:\d+$/, '')
		.replace(/^(\*?\.)/, '')
		.replace(/\.$/, '');
	return hostName(host);
}

/** Домен, каким его пишут: `xn--…` — буквами. Что обратно в то же самое не переводится, остаётся как есть. */
export function siteText(domain: string): string {
	return domain
		.split('.')
		.map((label) => {
			const text = label.startsWith('xn--') ? letters(label.slice(4)) : null;
			return text !== null && ascii(text) === label ? text : label;
		})
		.join('.');
}

/** Punycode, RFC 3492 §6.2; негодное — `null`. */
function letters(code: string): string | null {
	const cut = code.lastIndexOf('-');
	const out = [...code.slice(0, Math.max(cut, 0))];
	let [n, i, bias] = [128, 0, 72];
	for (let at = cut + 1; at < code.length; ) {
		const from = i;
		for (let weight = 1, k = 36; ; k += 36) {
			const digit = 'abcdefghijklmnopqrstuvwxyz0123456789'.indexOf(code[at++] ?? '-');
			if (digit < 0) return null;
			i += digit * weight;
			const least = Math.min(Math.max(k - bias, 1), 26);
			if (digit < least) break;
			weight *= 36 - least;
		}
		const size = out.length + 1;
		let delta = Math.floor((i - from) / (from === 0 ? 700 : 2));
		delta += Math.floor(delta / size);
		for (bias = 0; delta > 455; bias += 36) delta = Math.floor(delta / 35);
		bias += Math.floor((36 * delta) / (delta + 38));
		n += Math.floor(i / size);
		i %= size;
		if (n > 0x10ffff) return null;
		out.splice(i++, 0, String.fromCodePoint(n));
	}
	return out.join('');
}
