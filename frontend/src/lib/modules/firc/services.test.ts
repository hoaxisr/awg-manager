import { describe, expect, it } from 'vitest';
import { catalog } from './fixtures.test-helper';
import { listRow } from './listRows';
import { iconsOf } from './listIcons';
import { group, list } from './fixtures.test-helper';
import { everything, listsFor, readListUrl, titleFor } from './services';

describe('готовые списки', () => {
	// Мутации: показать из каталога готовый набор; потерять часть чужих.
	it('the catalog adds only what is not among the ready sets', () => {
		expect(everything(catalog()).map((s) => s.id)).toEqual([
			'sagernet/netflix',
			'sagernet/spotify',
			'sagernet/anthropic',
			'sagernet/habr',
		]);
	});

	it('one list per choice, each with its own number', () => {
		const lists = listsFor(['netflix', 'netflix', 'sagernet/habr', 'нет'], catalog());
		expect(lists.map((l) => [l.url, l.interval, l.fetchVia])).toEqual([
			['https://repo.hoaxisr.ru/rulesets/srs/netflix.srs', 86400, 'wan'],
			['https://raw.githubusercontent.com/SagerNet/sing-geosite/rule-set/geosite-habr.srs', 86400, 'wan'],
		]);
		expect(lists[0].id).toMatch(/^[0-9a-f]{8}$/);
		expect(lists[0].id).not.toBe(lists[1].id);
		expect(titleFor(['netflix', 'spotify'])).toBe('Netflix и Spotify');
		expect(titleFor(['netflix', 'sagernet/habr', 'spotify'])).toBe('Netflix, habr и Spotify');
	});

	it('the ready sets need no catalog, and what a chosen one holds is not added', () => {
		expect(listsFor(['instagram', 'meta'], null).map((l) => l.url)).toEqual([
			'https://raw.githubusercontent.com/SagerNet/sing-geosite/rule-set/geosite-meta.srs',
		]);
		expect(titleFor(['instagram', 'meta'])).toBe('Meta — все сервисы');
	});

	it('a ready set is known under its other address, a look-alike only by name and icon', () => {
		expect(listRow(list('l', { url: 'https://raw.githubusercontent.com/SagerNet/sing-geosite/rule-set/geosite-category-media.srs' }), 0)).toMatchObject({ title: 'Все медиа', icon: 'video' });
		expect(listRow(list('l', { url: 'https://x.example/twitter.srs' }), 0)).toMatchObject({ title: 'X (Twitter)', icon: 'x' });
		// Не из частых: чужой файл с тем же именем остаётся файлом.
		expect(listRow(list('l', { url: 'https://x.example/category-media.srs' }), 0)).toMatchObject({ title: 'category-media.srs', icon: 'file' });
	});

	it('a list of the catalog is named and drawn as its service', () => {
		const url = 'https://raw.githubusercontent.com/SagerNet/sing-geosite/rule-set/geosite-category-ads-all.srs';
		expect(listRow(list('l', { url }), 0)).toMatchObject({ title: 'Реклама и трекеры', icon: 'ban' });
		expect(iconsOf(group('a', { lists: [list('l', { url })] }))).toEqual(['ban']);
	});

	it('a list link is http or https with a server', () => {
		expect(readListUrl(' https://x.example/a?key=1 ')).toBe('https://x.example/a?key=1');
		for (const bad of ['x.example/a', 'ftp://x.example/a', 'https://', 'https:///a', 'https://x.example/a b'])
			expect(readListUrl(bad)).toBeNull();
	});
});
