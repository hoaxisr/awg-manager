// Своё правило словами: «Сайт с поддоменами. Обложки», «Адреса, TCP 443».
import { m } from '$lib/i18n';
import type { Rule, RuleType } from './groupTypes';
import { wayName } from './strategyWords';

export const TYPE_WORDS: Record<RuleType, () => string> = {
	namespace: m.m_firc_type_namespace,
	domain: m.m_firc_type_domain,
	wildcard: m.m_firc_type_wildcard,
	regex: m.m_firc_type_regex,
	subnet: m.m_firc_type_subnet,
	subnet6: m.m_firc_type_subnet6,
	dscp: m.m_firc_type_dscp,
};

/** `fircd` новее панели может прислать вид, которого она не знает: такое правило не трогают. */
export const isKnown = (type: RuleType) => Object.hasOwn(TYPE_WORDS, type);
export const typeWord = (type: RuleType) => (isKnown(type) ? TYPE_WORDS[type]() : type);
/** Правило про имя сайта, а не про адрес или метку. */
export const isSite = (type: RuleType) => ['namespace', 'domain', 'wildcard', 'regex'].includes(type);

export const isSubnet = (type: RuleType) => type === 'subnet' || type === 'subnet6';

export function ruleNote(rule: Rule): string {
	const ports = [rule.proto?.toUpperCase(), rule.ports].filter(Boolean).join(' ');
	const { tcp, quic } = rule.strategy ?? {};
	return [
		[typeWord(rule.type), ports].filter(Boolean).join(', '),
		rule.answer && m.m_firc_rule_answer({ answer: rule.answer }),
		tcp && m.m_firc_rule_way_tcp({ way: wayName(tcp) }),
		quic && m.m_firc_rule_way_quic({ way: wayName(quic) }),
		rule.comment && rule.comment[0].toUpperCase() + rule.comment.slice(1),
		rule.autolist && m.m_firc_rule_auto(),
	]
		.filter(Boolean)
		.join('. ');
}
