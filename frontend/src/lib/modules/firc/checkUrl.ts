// Адрес, по которому видно, что сервис открывается.
import { hostName } from '$lib/utils/hostName';
import { isIPv4 } from '$lib/utils/cidr';
import type { Rule } from './groupTypes';

const MAX = 256;
const SUGGESTED = 20;

/** Пусто — без проверки. `fircd` берёт http и https с именем или адресом IPv4. */
export function isCheckUrl(text: string): boolean {
	if (text === '') return true;
	if (text.length > MAX || /\s/.test(text)) return false;
	const host = /^https?:\/\/([^/?#:@]+)(?::\d{1,5})?(?:[/?#].*)?$/i.exec(text)?.[1];
	return host !== undefined && (isIPv4(host) || hostName(host) !== null);
}

/** Страницы своих сайтов. */
export function checkSuggestions(rules: Rule[] = []): string[] {
	const names = rules.filter((r) => r.enable && (r.type === 'domain' || r.type === 'namespace')).map((r) => hostName(r.rule));
	return [...new Set(names)].filter((n) => n !== null).slice(0, SUGGESTED).map((n) => `https://${n}/`);
}
