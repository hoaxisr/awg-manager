import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { checkSuggestions, isCheckUrl } from './checkUrl';
import { group, list, rule } from './fixtures.test-helper';
import { fieldCard, fieldRule, problemsOf } from './groupProblems';
import type { Group } from './groupTypes';

const texts = (over: Partial<Group>) => problemsOf(group('a', over)).map((p) => [p.card, p.text]);

describe('чего не примет fircd', () => {
	it('nothing wrong with an ordinary group', () => {
		const rules = [rule('x.example', { answer: '10.0.0.1', strategy: { tcp: 'golden:1' } }), rule('10.0.0.0/8', { type: 'subnet' })];
		expect(texts({ rules, lists: [list('l')], check: 'https://x.example/' })).toEqual([]);
		expect(texts({ interface: 'dns', resolve: { server: '1.1.1.1' } })).toEqual([]);
		expect(texts({ interface: 'hosts', rules: [rule('x.example', { answer: '10.0.0.1' })] })).toEqual([]);
	});

	it.each<[string, Partial<Group>, string, string]>([
		['no tunnel', { interface: '' }, 'target', m.m_firc_problem_no_tunnel()],
		['five tunnels', { interface: ['a', 'b', 'c', 'd', 'e'] }, 'target', m.m_firc_problem_tunnels({ max: 4 })],
		['seventeen lists', { lists: Array.from({ length: 17 }, (_, i) => list(`l${i}`)) }, 'lists', m.m_firc_problem_lists({ max: 16 })],
		['bad page', { check: 'ftp://x.example' }, 'check', m.m_firc_problem_check()],
		['dns without a server', { interface: 'dns' }, 'dns', m.m_firc_problem_no_dns()],
		['plain dns by name', { resolve: { server: 'dns.example' } }, 'dns', m.m_firc_problem_dns_name()],
		['addresses in own answers', { interface: 'hosts', rules: [rule('10.0.0.0/8', { type: 'subnet' })] }, 'rules', m.m_firc_problem_subnet({ rule: '10.0.0.0/8' })],
		['own answers without one', { interface: 'hosts', rules: [rule('x.example')] }, 'rules', m.m_firc_problem_no_answer({ rule: 'x.example' })],
		['an answer in a blocked group', { interface: 'block', rules: [rule('x.example', { answer: '10.0.0.1' })] }, 'rules', m.m_firc_problem_answer({ rule: 'x.example' })],
		['a pin without a tunnel', { interface: 'blackhole', rules: [rule('x.example', { strategy: { tcp: 'none' } })] }, 'rules', m.m_firc_problem_way({ rule: 'x.example' })],
	])('%s', (_, over, card, text) => expect(texts(over)).toEqual([[card, text]]));

	// Мутация: брать имя поля целиком.
	it('finds the card and the rule of a refusal', () => {
		expect(['rules[2].answer', 'lists.fetchVia', 'interface', 'block', 'devices', 'check', 'resolve.server', 'cloudflare', 'icon', ''].map(fieldCard)).toEqual([
			'rules', 'lists', 'target', 'target', 'devices', 'check', 'dns', 'dns', null, null,
		]);
		const rules = [rule('a'), rule('b'), rule('c')];
		expect([fieldRule('rules[2].answer', rules)?.id, fieldRule('check', rules)]).toEqual(['c', undefined]);
	});
});

describe('страница проверки', () => {
	it('http and https with a name or IPv4', () => {
		const good = ['', 'https://x.example', 'http://1.2.3.4:8080/a?b=c', 'https://x.example/generate_204'];
		const bad = ['x.example', 'ftp://x.example', 'https://', 'https://[::1]/', 'https://x y.example/', 'https://u:p@x.example/', `https://x.example/${'a'.repeat(256)}`];
		expect(good.filter((u) => !isCheckUrl(u))).toEqual([]);
		expect(bad.filter(isCheckUrl)).toEqual([]);
	});

	it('suggests own sites that are on', () => {
		const rules = [rule('a.example'), rule('a.example', { type: 'domain' }), rule('off.example', { enable: false }), rule('*.b.example', { type: 'wildcard' })];
		expect(checkSuggestions(rules)).toEqual(['https://a.example/']);
	});
});
