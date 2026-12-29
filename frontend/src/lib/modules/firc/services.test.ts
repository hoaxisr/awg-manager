import { describe, expect, it } from 'vitest';
import { catalog } from './fixtures.test-helper';
import { listRow } from './listRows';
import { iconsOf } from './listIcons';
import { group, list } from './fixtures.test-helper';
import { available, everything, listsFor, readListUrl, titleFor } from './services';

describe('готовые списки', () => {
	// Мутации: показывать то, чего в каталоге нет; брать второй источник вперёд первого.
	it('offers only what the router catalog has', () => {
		expect(available(catalog()).map((s) => [s.id, s.url])).toEqual([
			['youtube', 'https://h.example/srs/youtube.srs'],
			['anthropic', 'https://s.example/geosite-anthropic.srs'],
			['netflix', 'https://h.example/srs/netflix.srs'],
			['spotify', 'https://s.example/geosite-spotify.srs'],
			['blocked', 'https://h.example/srs/rkn.srs'],
			['ads', 'https://s.example/geosite-category-ads-all.srs'],
		]);
		expect(everything(catalog()).map((s) => s.id)).toContain('sagernet/habr');
	});

	it('one list per choice, each with its own number', () => {
		const lists = listsFor(['netflix', 'hoaxisr/netflix', 'sagernet/habr', 'нет'], catalog());
		expect(lists.map((l) => [l.url, l.interval, l.fetchVia])).toEqual([
			['https://h.example/srs/netflix.srs', 86400, 'wan'],
			['https://s.example/geosite-habr.srs', 86400, 'wan'],
		]);
		expect(lists[0].id).toMatch(/^[0-9a-f]{8}$/);
		expect(lists[0].id).not.toBe(lists[1].id);
		expect(titleFor(['netflix', 'spotify'])).toBe('Netflix и Spotify');
		expect(titleFor(['netflix', 'sagernet/habr', 'spotify'])).toBe('Netflix, habr и Spotify');
	});

	it('a list of the catalog is named and drawn as its service', () => {
		const url = 'https://s.example/geosite-category-ads-all.srs';
		expect(listRow(list('l', { url }), 0)).toMatchObject({ title: 'Реклама', icon: 'ban' });
		expect(iconsOf(group('a', { lists: [list('l', { url })] }))).toEqual(['ban']);
	});

	it('a list link is http or https with a server', () => {
		expect(readListUrl(' https://x.example/a?key=1 ')).toBe('https://x.example/a?key=1');
		for (const bad of ['x.example/a', 'ftp://x.example/a', 'https://', 'https:///a', 'https://x.example/a b'])
			expect(readListUrl(bad)).toBeNull();
	});
});
