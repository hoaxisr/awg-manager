// Чего fircd не примет — до отправки, и к какой карточке относится его отказ.
import { m } from '$lib/i18n';
import type { Group, Rule } from './groupTypes';
import { isCheckUrl } from './checkUrl';
import { namedServer } from './resolveChoice';
import { isKnown, isSubnet } from './ruleWords';
import { kindOf, MAX_TUNNELS, takesDscp, tunnelsOf } from './targetChoice';

export type CardId = 'lists' | 'rules' | 'target' | 'devices' | 'check' | 'dns';

export interface Problem {
	card: CardId;
	text: string;
}

export const MAX_LISTS = 16;

function ruleProblem(rule: Rule, group: Group): string {
	const kind = kindOf(group);
	const name = { rule: rule.rule };
	// О незнакомом виде судит только `fircd`.
	if (!isKnown(rule.type)) return '';
	if (rule.type === 'dscp' && !takesDscp(kind)) return m.m_firc_problem_dscp(name);
	if ((kind === 'dns' || kind === 'hosts') && isSubnet(rule.type)) return m.m_firc_problem_subnet(name);
	if (kind === 'hosts' && !rule.answer) return m.m_firc_problem_no_answer(name);
	if (kind !== 'hosts' && kind !== 'tunnels' && rule.answer) return m.m_firc_problem_answer(name);
	if (kind !== 'tunnels' && rule.strategy) return m.m_firc_problem_way(name);
	return '';
}

export function problemsOf(group: Group): Problem[] {
	const kind = kindOf(group);
	const tunnels = tunnelsOf(group);
	const found: [CardId, string | false][] = [
		['target', tunnels.length === 0 && m.m_firc_problem_no_tunnel()],
		['target', tunnels.length > MAX_TUNNELS && m.m_firc_problem_tunnels({ max: MAX_TUNNELS })],
		['lists', (group.lists?.length ?? 0) > MAX_LISTS && m.m_firc_problem_lists({ max: MAX_LISTS })],
		['check', !isCheckUrl(group.check ?? '') && m.m_firc_problem_check()],
		['dns', kind === 'dns' && !group.resolve?.server && m.m_firc_problem_no_dns()],
		['dns', namedServer(group.resolve?.server) !== undefined && m.m_firc_problem_dns_name()],
		...(group.rules ?? []).map((r): [CardId, string] => ['rules', ruleProblem(r, group)]),
	];
	return found.flatMap(([card, text]) => (text ? [{ card, text }] : []));
}

const CARDS: Record<string, CardId> = {
	lists: 'lists',
	rules: 'rules',
	interface: 'target',
	block: 'target',
	devices: 'devices',
	check: 'check',
	resolve: 'dns',
	cloudflare: 'dns',
};

/** `rules[2].answer` → «rules»; `null` — отказ не об одной карточке. */
export const fieldCard = (field: string): CardId | null => CARDS[/^\w+/.exec(field)?.[0] ?? ''] ?? null;

/** Правило, о котором отказ. */
export const fieldRule = (field: string, rules: Rule[] = []): Rule | undefined => rules[Number(/^rules\[(\d+)\]/.exec(field)?.[1] ?? NaN)];
