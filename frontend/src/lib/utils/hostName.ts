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
