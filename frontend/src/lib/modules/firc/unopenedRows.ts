// Строки закладки «Не открываются»: слова причин, имена устройств и что уже добавлено.
import { m } from '$lib/i18n';
import { cidrOf, type AutolistState, type Candidate, type Hosts } from './autolistApi';
import type { Group } from './groupTypes';

const WHY: Record<Candidate['why'], () => string> = {
	reset: m.m_firc_why_reset,
	freeze: m.m_firc_why_freeze,
	'no-answer': m.m_firc_why_no_answer,
	'no-connect': m.m_firc_why_no_connect,
};

export function namesOf(addresses: string[], { hosts, peers = [] }: Hosts): string {
	const names = new Map<string, string>();
	for (const h of [...peers, ...hosts]) {
		if (!h.name) continue;
		for (const ip of [h.ip, ...(h.ip6 ?? [])]) names.set(ip.toLowerCase(), h.name);
	}
	return [...new Set(addresses.map((a) => names.get(a.toLowerCase()) ?? a))].join(', ');
}

const waiting = (state: AutolistState | null) =>
	state?.candidates.filter((c) => c.state === 'candidate' || c.state === 'checking') ?? [];

export const badgeCount = (state: AutolistState | null) => waiting(state).length;

export function foundRows(state: AutolistState | null, hosts: Hosts) {
	return waiting(state).map((c) => {
		const checking = c.state === 'checking';
		// Итоги — новые первыми.
		const confirmed = state?.probes.results.find((r) => r.host === c.host)?.verdict === 'blocked';
		return {
			domain: c.domain,
			host: c.host,
			why: WHY[c.why]?.() ?? c.why,
			checking,
			note: checking ? m.m_firc_un_checking() : confirmed ? m.m_firc_un_confirmed() : '',
			who: namesOf(c.clients, hosts),
			fails: c.fails || '—',
			lastAt: c.lastAt,
		};
	});
}

/** По меткам правил, а не по найденным: найденные `fircd` держит только в памяти. */
export function addedRows(groups: Group[]) {
	return groups.flatMap((g) =>
		(g.rules ?? [])
			.filter((r) => r.autolist)
			// Выключенное правило с меткой выключила перепроверка: выключенное руками метку теряет.
			.map((r) => ({ groupId: g.id, ruleId: r.id, domain: r.rule, group: g.name, off: !r.enable })),
	);
}

export function addressRows(state: AutolistState | null, groups: Group[], hosts: Hosts) {
	return (state?.addresses ?? [])
		.filter((a) => a.outcome === 'failed')
		.map((a) => {
			const offered = a.groups.flatMap((id) => groups.filter((g) => g.id === id));
			const cidr = cidrOf(a.address);
			return {
				key: `${a.address} ${a.proto}/${a.port}`,
				source: a,
				who: namesOf(a.clients, hosts),
				groups: offered.map((g) => ({ id: g.id, name: g.name })),
				/** Где это правило уже есть. */
				added: offered.find((g) => g.rules?.some((r) => r.rule === cidr))?.name,
			};
		});
}
