// Страна узла по его имени: в ответах движков её нет. Флаг-эмодзи, иначе код отдельным словом («NL-3»), иначе
// название страны в имени (русское или английское).

/** Буквы регионального индикатора — «🇳🇱» это пара знаков U+1F1E6…U+1F1FF. */
const EMOJI = /[\u{1F1E6}-\u{1F1FF}]{2}/u;
const WORD = /[^\p{L}]+/u;
/** Коды, которые в именах узлов значат другое: гигабайты, телевидение. */
const NOT_COUNTRY = new Set(['GB', 'TV', 'WS']);

const names = (locale: string) => new Intl.DisplayNames([locale], { type: 'region', fallback: 'none' });

function known(code: string): boolean {
	return names('en').of(code) !== undefined;
}

/** Названия стран на обоих языках → код; собирается один раз. */
let byName: [string, string][] | null = null;
function countryNames(): [string, string][] {
	if (byName) return byName;
	const langs = [names('ru'), names('en')];
	const out: [string, string][] = [];
	for (let a = 65; a <= 90; a++)
		for (let b = 65; b <= 90; b++) {
			const code = String.fromCharCode(a, b);
			// Отменённые коды называются так же, как нынешние: «DD» — тоже «Germany».
			if (new Intl.Locale(`und-${code}`).region !== code) continue;
			for (const lang of langs) {
				const name = lang.of(code);
				if (name) out.push([name.toLocaleLowerCase(), code]);
			}
		}
	// Длинные раньше: «Южный Судан» не «Судан».
	return (byName = out.sort((x, y) => y[0].length - x[0].length));
}

function fromEmoji(emoji: string): string {
	return [...emoji].map((c) => String.fromCharCode(c.codePointAt(0)! - 0x1f1e6 + 65)).join('');
}

export function flagEmoji(code: string): string {
	return [...code].map((c) => String.fromCodePoint(c.charCodeAt(0) - 65 + 0x1f1e6)).join('');
}

export const countryName = (code: string, locale: string): string => names(locale).of(code) ?? code;

export interface NodeCountry {
	/** `null` — не узнали. */
	code: string | null;
	/** Имя без флага, который вынесен в значок. */
	name: string;
}

export function countryOf(name: string): NodeCountry {
	const emoji = EMOJI.exec(name);
	if (emoji) {
		const rest = name.replace(emoji[0], '').replace(/\s{2,}/g, ' ').trim();
		return { code: fromEmoji(emoji[0]), name: rest || name };
	}
	for (const word of name.split(WORD)) {
		if (!/^[A-Z]{2}$/.test(word) || NOT_COUNTRY.has(word)) continue;
		const code = word === 'UK' ? 'GB' : word;
		if (known(code)) return { code, name };
	}
	const lower = name.toLocaleLowerCase();
	const hit = countryNames().find(([country]) => {
		const at = lower.indexOf(country);
		return at >= 0 && !/\p{L}/u.test(lower[at - 1] ?? '') && !/\p{L}/u.test(lower[at + country.length] ?? '');
	});
	return { code: hit ? hit[1] : null, name };
}
