// Вставленный текст по строкам: что из него станет правилом и почему не всё.
import { m } from '$lib/i18n';
import { newId } from './groupEdit';
import type { Rule, RuleType } from './groupTypes';
import { readRule } from './ruleInput';
import { isSubnet } from './ruleWords';
import { kindOf, takesDscp, type Kind } from './targetChoice';

export interface RuleLine {
	/** Как вставили. */
	line: string;
	/** `null` — не взяли. */
	rule: Rule | null;
	/** От адреса страницы остался только сайт. */
	siteOnly?: boolean;
	problem?: string;
}

/** Имена из файлов hosts, что в каждом таком есть и никому не нужны. */
const LOCAL = /^(localhost(\.localdomain)?|broadcasthost|local|ip6-[a-z]+)$/i;

function typeOf(text: string): RuleType {
	if (/^\^.*\$$/.test(text)) return 'regex';
	if (/[*?]/.test(text) && !text.includes('://')) return 'wildcard';
	if (readRule('subnet6', text)) return 'subnet6';
	return readRule('subnet', text) ? 'subnet' : 'namespace';
}

/** Только имя из адреса страницы: `https://i.ytimg.com/vi` → `i.ytimg.com`. */
const siteOf = (text: string) => /^(?:[a-z][a-z0-9+.-]*:\/\/)?(?:[^/@\s]*@)?([^/:?#\s]+)(?::\d+)?(?=[/?#:]|$)/i.exec(text)?.[1];

function read(text: string, kind: Kind): Omit<RuleLine, 'line'> {
	const mark = /^dscp:(.*)$/i.exec(text)?.[1];
	if (mark !== undefined) {
		if (!takesDscp(kind)) return { rule: null, problem: m.m_firc_line_dscp() };
		const rule = readRule('dscp', mark);
		return rule ? { rule: { id: newId(), type: 'dscp', rule, enable: true } } : { rule: null, problem: m.m_firc_rule_bad_dscp() };
	}
	const type = typeOf(text);
	if ((kind === 'dns' || kind === 'hosts') && isSubnet(type)) return { rule: null, problem: m.m_firc_line_subnet() };
	let value = readRule(type, text);
	let siteOnly = false;
	if (value === null && type === 'namespace') {
		const site = siteOf(text);
		value = site === undefined ? null : readRule(type, site);
		siteOnly = value !== null && value !== text;
	}
	if (value === null) return { rule: null, problem: m.m_firc_line_bad() };
	return { rule: { id: newId(), type, rule: value, enable: true }, ...(siteOnly && { siteOnly }) };
}

const key = (r: Pick<Rule, 'type' | 'rule'>) => `${r.type} ${r.rule.toLowerCase()}`;

/** `have` — что в группе уже есть. Пустые строки и комментарии пропускаются молча. */
export function readLines(text: string, group: { interface: string | string[]; rules?: Rule[] }): RuleLine[] {
	const kind = kindOf(group);
	const seen = new Set((group.rules ?? []).map(key));
	return text.split('\n').flatMap((raw) => {
		const line = raw.trim().replace(/\s+#.*$/, '');
		if (!line || line.startsWith('#')) return [];
		// Строка hosts: адрес и имена. Адрес нужен только группе своих ответов.
		const [first, ...names] = line.split(/\s+/);
		const hosts = names.length > 0 && !first.includes('/') && (readRule('subnet', first) ?? readRule('subnet6', first)) !== null;
		const found: RuleLine[] = hosts
			? names.filter((n) => !LOCAL.test(n)).map((n) => {
					const one = read(n, kind);
					if (one.rule && kind === 'hosts') one.rule = { ...one.rule, type: 'domain', answer: first };
					return { line: n, ...one };
				})
			: [kind === 'hosts' ? { line, rule: null, problem: m.m_firc_line_hosts() } : { line, ...read(line, kind) }];
		return found.map((x) => {
			if (!x.rule) return x;
			if (seen.has(key(x.rule))) return { line: x.line, rule: null, problem: m.m_firc_line_known() };
			seen.add(key(x.rule));
			return x;
		});
	});
}
