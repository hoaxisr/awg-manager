import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { group } from './fixtures.test-helper';
import type { RuleType } from './groupTypes';
import { rowsOf, whatNote } from './groupRows';
import { iconsOf } from './listIcons';

const ctx = { interfaces: [], tunnels: [], states: [], coreTunnels: [] };
const rule = (text: string, type: RuleType = 'namespace') => ({ id: text, type, rule: text, enable: true });
const list = (url: string) => ({ id: url, url });
const GROUPS = [group('a', { name: 'Видео', rules: [rule('youtube.com')] }), group('b', { name: 'Нейросети', rules: [rule('openai.com', 'domain')] })];
const found = (search: string) => rowsOf(GROUPS, ctx, search).map((r) => [r.key, r.n]);

describe('строки групп', () => {
	// Мутации: искать только по названию; перенумеровать найденное.
	it('finds by name and by own site, keeping the place in the order', () => {
		expect(found('')).toEqual([['a', 1], ['b', 2]]);
		expect(found(' нейро')).toEqual([['b', 2]]);
		expect(found('OpenAI')).toEqual([['b', 2]]);
		expect(found('www.youtube.com')).toEqual([['a', 1]]);
		// Правило «только этот адрес» поддомены не покрывает.
		expect(found('api.openai.com')).toEqual([]);
	});

	it('says what the group holds', () => {
		expect(whatNote(group('a'))).toBe(m.m_firc_group_empty());
		expect(whatNote(group('a', { lists: [list('u')] }))).toBe(m.m_firc_one_list());
		expect(whatNote(group('a', { rules: [rule('x')] }))).toBe(m.m_firc_count_sites({ count: 1 }));
		expect(whatNote(group('a', { rules: [rule('x')], interface: 'hosts' }))).toBe(m.m_firc_count_names({ count: 1 }));
		expect(whatNote(group('a', { rules: [rule('x'), rule('10.0.0.0/8', 'subnet')] }))).toBe(m.m_firc_count_rules({ count: 2 }));
		const full = group('a', { lists: [list('u1'), list('u2'), list('u3')], rules: [rule('x')], devices: { allow: ['a', 'b'] } });
		expect(whatNote(full)).toBe(`${m.m_firc_count_lists({ count: 3 })}, ${m.m_firc_count_sites({ count: 1 })}. ${m.m_firc_only({ count: 2 })}`);
		expect(whatNote(group('a', { rules: [rule('x')], devices: { deny: ['a'] } }))).toContain(m.m_firc_except({ count: 1 }));
	});

	it('takes the own icon, else the lists, else by what the group does', () => {
		const lists = ['https://e/geosite-youtube.srs', 'https://e/discord.srs?token=1', 'https://e/unknown.srs', 'https://e/youtube.lst'].map(list);
		expect(iconsOf(group('a', { icon: 'Steam', lists }))).toEqual(['Steam']);
		expect(iconsOf(group('a', { icon: 'dashboard.svg!plex', lists }))).toEqual(['dashboard.svg!plex']);
		expect(iconsOf(group('a', { icon: 'lucide.no!such', lists }))).toEqual(['youtube', 'discord']);
		expect(iconsOf(group('a', { interface: 'block' }))).toEqual(['ban']);
		expect(iconsOf(group('a', { interface: 'hosts' }))).toEqual(['home']);
		expect(iconsOf(group('a'))).toEqual(['layers']);
	});
});
