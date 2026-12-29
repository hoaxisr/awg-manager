import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { autolistState, candidate, group } from './fixtures.test-helper';
import { addedRows, addressRows, badgeCount, foundRows, namesOf } from './unopenedRows';

const hosts = {
	hosts: [{ ip: '10.0.0.2', ip6: ['FD00::2'], name: 'Компьютер' }],
	peers: [{ ip: '10.9.0.2', name: 'Телефон' }],
};
const state = autolistState({
	candidates: [
		candidate('a.org'),
		candidate('b.com', { host: 'api.b.com', why: 'freeze', clients: ['10.9.0.2', '10.0.0.9'] }),
		candidate('c.net', { why: 'no-answer', fails: 0, state: 'checking' }),
		candidate('d.org', { state: 'added' }),
		candidate('e.org', { state: 'off' }),
	],
	probes: {
		usedHour: 1,
		results: [
			{ host: 'api.b.com', verdict: 'blocked' },
			{ host: 'a.org', verdict: 'open' },
			{ host: 'a.org', verdict: 'blocked' },
		],
	},
});

describe('строки «Не открываются»', () => {
	// Мутации: искать итог по домену, а не по имени; брать не первый (новейший) итог.
	it('words the reason and what the router check said', () => {
		const rows = foundRows(state, hosts);
		expect(rows.map((r) => [r.domain, r.why, r.note, r.who, r.fails])).toEqual([
			['a.org', m.m_firc_why_reset(), '', 'Компьютер', 3],
			['b.com', m.m_firc_why_freeze(), m.m_firc_un_confirmed(), 'Телефон, 10.0.0.9', 3],
			['c.net', m.m_firc_why_no_answer(), m.m_firc_un_checking(), 'Компьютер', '—'],
		]);
	});

	// Мутация: считать все.
	it('counts only what waits for a decision', () => {
		expect(badgeCount(state)).toBe(3);
		expect(badgeCount(null)).toBe(0);
	});

	it('names a device by any of its addresses, once', () => {
		expect(namesOf(['10.0.0.2', 'fd00::2'], hosts)).toBe('Компьютер');
	});

	// Мутации: брать правила без метки; не отличать выключенное перепроверкой.
	it('takes the added sites from the marked rules', () => {
		const rule = (id: string, enable: boolean, autolist?: string) => ({ id, type: 'namespace', rule: `${id}.org`, enable, autolist });
		const rows = addedRows([group('g', { name: 'Видео', rules: [rule('a', true, 'a.org'), rule('b', true), rule('c', false, 'c.org')] })]);
		expect(rows).toEqual([
			{ groupId: 'g', ruleId: 'a', domain: 'a.org', group: 'Видео', off: false },
			{ groupId: 'g', ruleId: 'c', domain: 'c.org', group: 'Видео', off: true },
		]);
	});

	// Мутации: показывать bypass; не замечать своё правило.
	it('offers addresses that are not rules yet', () => {
		const address = (ip: string, outcome: 'failed' | 'bypass') => ({
			address: ip,
			outcome,
			proto: 'tcp' as const,
			port: 443,
			ptr: '',
			name: '',
			fails: 2,
			clients: [],
			lastAt: 1,
			groups: ['g', 'gone'],
		});
		const groups = [group('g', { name: 'Видео', rules: [{ id: 'r', type: 'subnet', rule: '1.1.1.1/32', enable: true }] })];
		const rows = addressRows(
			autolistState({ addresses: [address('1.1.1.1', 'failed'), address('2.2.2.2', 'failed'), address('3.3.3.3', 'bypass')] }),
			groups,
			hosts,
		);
		expect(rows.map((r) => [r.source.address, r.added, r.groups.map((g) => g.id)])).toEqual([
			['1.1.1.1', 'Видео', ['g']],
			['2.2.2.2', undefined, ['g']],
		]);
	});
});
