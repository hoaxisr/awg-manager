// Причина от ядра `{code, message, details?}`: фраза панели по коду и слова ядра о ней.
import type { OpError } from '$lib/api/coreModules';

export type ReasonTexts = Record<string, (d: Record<string, unknown>) => string>;

export interface ReasonView {
	text: string;
	/** Слова ядра как есть, если в них не то же самое, — под «Подробности». */
	raw?: string;
}

/** Слова ядра — со строчной буквы, а здесь это фраза. */
const sentence = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);

const bare = (text: string) => text.replace(/\.$/, '');

/** Незнакомый код (ядро новее панели) — словами ядра. */
export function worded(texts: ReasonTexts, { code, message, details }: OpError): ReasonView {
	const said = sentence(message);
	const text = Object.hasOwn(texts, code) ? texts[code](details ?? {}) : said;
	return bare(text) === bare(said) ? { text } : { text, raw: message };
}
