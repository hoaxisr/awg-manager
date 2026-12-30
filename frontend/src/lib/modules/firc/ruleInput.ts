// Правило в окне правки: то, что fircd примет, и вид, в котором его записать.
import { isIPv4, isNet } from '$lib/utils/cidr';
import { hostName } from '$lib/utils/hostName';
import { isIPv6Entry } from '$lib/utils/ipFamily';
import type { RuleType } from './groupTypes';

const MAX_PORTS = 15;
export const MAX_COMMENT = 256;

const isMask = (text: string) =>
	text.length <= 253 && text.replace(/\.$/, '').split('.').every((l) => /^[a-z0-9\-_*?]{1,63}$/i.test(l));

/** Само правило; `null` — такое не примут. Выражение проверит `fircd`: у браузера другой их вид. */
export function readRule(type: RuleType, text: string): string | null {
	const rule = text.trim();
	if (rule === '') return null;
	if (type === 'regex') return rule;
	if (type === 'dscp') return /^([1-9]|[1-5]\d|6[0-3])$/.test(rule) ? rule : null;
	if (type === 'wildcard') return isMask(rule) ? rule : null;
	if (type === 'subnet' || type === 'subnet6') return isNet(rule) && isIPv6Entry(rule) === (type === 'subnet6') ? rule : null;
	return hostName(rule.replace(/\.$/, ''));
}

/** «443, 8000-8100» → «443,8000-8100»; диапазон считается за два. */
export function readPorts(text: string): string | null {
	const ports = text.split(',').map((p) => p.trim()).filter(Boolean);
	let slots = 0;
	for (const port of ports) {
		const [, from, to = from] = /^(\d{1,5})(?:-(\d{1,5}))?$/.exec(port) ?? [];
		if (from === undefined || +from < 1 || +to > 65535 || +from > +to) return null;
		slots += from === to ? 1 : 2;
	}
	return slots <= MAX_PORTS ? ports.join(',') : null;
}

/** Чем отвечать на имя: адрес или другое имя. Адреса самого роутера — только в группе своих ответов. */
export function readAnswer(text: string, own: boolean): string | null {
	const answer = text.trim();
	if (isIPv4(answer)) return own || (answer !== '0.0.0.0' && !answer.startsWith('127.')) ? answer : null;
	if (answer.includes(':')) return isIPv6Entry(answer) && !answer.includes('/') && (own || !/^[0:]*1?$/.test(answer)) ? answer : null;
	return hostName(answer.replace(/\.$/, ''));
}

/** Не одна строка или длиннее, чем хранит `fircd`. */
export const isComment = (text: string) => !/[\p{Cc}\p{Zl}\p{Zp}]/u.test(text) && new TextEncoder().encode(text.trim()).length <= MAX_COMMENT;
