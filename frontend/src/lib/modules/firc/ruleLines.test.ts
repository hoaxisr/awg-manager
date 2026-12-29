import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { group, rule } from './fixtures.test-helper';
import { readLines } from './ruleLines';

const read = (text: string, over: Parameters<typeof group>[1] = {}) =>
	readLines(text, group('a', over)).map(({ line, rule: r, siteOnly, problem }) =>
		r ? [line, r.type, r.rule, ...(r.answer ? [r.answer] : []), ...(siteOnly ? ['site'] : [])] : [line, problem],
	);

describe('вставленное по строкам', () => {
	it('reads the four lines of the mock', () => {
		expect(read('ytimg.com\n*.googlevideo.com\n104.21.0.0/16\nhttps://i.ytimg.com/vi')).toEqual([
			['ytimg.com', 'namespace', 'ytimg.com'],
			['*.googlevideo.com', 'wildcard', '*.googlevideo.com'],
			['104.21.0.0/16', 'subnet', '104.21.0.0/16'],
			['https://i.ytimg.com/vi', 'namespace', 'i.ytimg.com', 'site'],
		]);
	});

	// Мутации: взять мусор; брать комментарии; не убрать повтор.
	it('takes no rubbish, no comments and nothing twice', () => {
		expect(read('# свои\n\n^a\\.b$\n2a00::/32\nслово и ещё\n999.1.1.1\nyandex.ru # поиск\nyandex.ru\nold.ru', { rules: [rule('old.ru')] })).toEqual([
			['^a\\.b$', 'regex', '^a\\.b$'],
			['2a00::/32', 'subnet6', '2a00::/32'],
			['слово и ещё', m.m_firc_line_bad()],
			['999.1.1.1', m.m_firc_line_bad()],
			['yandex.ru', 'namespace', 'yandex.ru'],
			['yandex.ru', m.m_firc_line_known()],
			['old.ru', m.m_firc_line_known()],
		]);
	});

	// Мутация: оставить адрес из hosts в обычной группе.
	it('a hosts line gives names; the address stays only in a hosts group', () => {
		const text = '0.0.0.0 localhost ads.example t.example';
		expect(read(text)).toEqual([
			['ads.example', 'namespace', 'ads.example'],
			['t.example', 'namespace', 't.example'],
		]);
		expect(read('10.0.0.5 nas\nplain.example\n10.0.0.0/8', { interface: 'hosts' })).toEqual([
			['nas', 'domain', 'nas', '10.0.0.5'],
			['plain.example', m.m_firc_line_hosts()],
			['10.0.0.0/8', m.m_firc_line_hosts()],
		]);
		expect(read('10.0.0.0/8', { interface: 'dns' })).toEqual([['10.0.0.0/8', m.m_firc_line_subnet()]]);
	});
});
