import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { list } from './fixtures.test-helper';
import { listRow, listTitle } from './listRows';

const NOW = new Date(2026, 11, 29, 14, 0).getTime();
const at = (...d: [number, number, number, number, number]) => new Date(...d).getTime() / 1000;
const row = (over: Parameters<typeof list>[1]) => listRow(list('l', over), NOW);

describe('готовые списки', () => {
	it('is called by its service, else by the file', () => {
		expect(listTitle('https://cdn.example/geosite-youtube.srs')).toBe('YouTube');
		expect(row({ url: 'https://cdn.example/geosite-youtube.srs' }).icon).toBe('youtube');
		expect(listTitle('https://cdn.example/a/my.txt?token=SECRET')).toBe('my.txt');
		expect(row({ url: 'https://cdn.example/a/my.txt' }).icon).toBe('file');
		expect(listTitle('https://user:SECRET@cdn.example/')).toBe('cdn.example');
		// Мутация: показывать любой последний кусок пути.
		expect(listTitle('https://cdn.example/list/SECRETKEY?x=1')).toBe('cdn.example');
		expect(listTitle('https://cdn.example/list/SECRET.de1')).toBe('cdn.example');
	});

	it('how many rules and when', () => {
		expect(row({ rulesTotal: 178, lastUpdate: at(2026, 11, 29, 4, 10) }).note).toBe('178 правил. Обновлён сегодня в 04:10');
		expect(row({ rulesTotal: 1, lastUpdate: at(2026, 11, 26, 4, 10) }).note).toBe('1 правило. Обновлён 3 дня назад');
		expect(row({ rulesTotal: 0 }).note).toBe('0 правил. Ещё не скачан');
		expect(row({ rulesTotal: 5, unanswered: 2 }).note).toContain(m.m_firc_list_unanswered({ count: 2 }));
	});

	// Мутации: прятать отказ; показать адрес из него; терять, когда список обновлялся.
	it('shows why the download failed, without the address', () => {
		const failed = row({ rulesTotal: 3, lastUpdate: at(2026, 11, 29, 4, 10), sync: { state: 'error', error: 'GET https://x.example/l?key=SECRET: 404' } });
		expect(failed.error).toBe('GET … 404');
		expect(failed.note).toBe('3 правила. Обновлён сегодня в 04:10');
	});

	it('how far the download is', () => {
		const going = (progress: NonNullable<ReturnType<typeof list>['sync']>['progress']) => row({ sync: { state: 'fetching', progress } });
		expect(row({ sync: { state: 'queued' } })).toMatchObject({ busy: true, note: m.m_firc_list_queued() });
		expect(going({ stage: 'fetch', bytes: 50, total: 200 }).note).toBe('Скачивается: 25%');
		expect(going({ stage: 'fetch', bytes: 2048, total: 0 }).note).toBe('Скачивается: 2 КБ');
		expect(going({ stage: 'parse', lines: 5 }).note).toBe(m.m_firc_list_reading());
		expect(going(null).note).toBe(m.m_firc_list_fetching());
	});
});
