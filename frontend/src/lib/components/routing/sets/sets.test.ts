import { describe, expect, it } from 'vitest';
import { isIcon } from '$lib/components/ui/entityIcons';
import { CATALOG, CATEGORIES, listKey, POPULAR, setById, setOfUrl } from './sets';

describe('ready sets data', () => {
	it('every id is a valid tag and every url is an https .srs that no other set has', () => {
		expect(CATALOG).toHaveLength(78);
		for (const { id, url } of CATALOG) {
			expect(id).toMatch(/^[A-Za-z0-9_-]{1,32}$/);
			expect(url).toMatch(/^https:\/\/\S+\.srs$/);
		}
		expect(new Set(CATALOG.map((x) => x.id)).size).toBe(78);
		expect(new Set(CATALOG.map((x) => listKey(x.url))).size).toBe(78);
	});

	it('every section and every icon is known', () => {
		expect(CATALOG.filter((x) => !(x.category in CATEGORIES) || !isIcon(x.icon)).map((x) => x.id)).toEqual([]);
	});

	it('composites and the popular ones name only sets that are here; the subnets that need a route each are not', () => {
		const named = [...CATALOG.flatMap((x) => x.covers ?? []), ...POPULAR];
		expect(named.length).toBeGreaterThan(POPULAR.length);
		expect(named.filter((id) => !setById(id))).toEqual([]);
		expect(setById('rknasnblock')).toBeUndefined();
	});

	it('a set is the same at every address of its source, and only there', () => {
		const id = (url: string) => setOfUrl(url)?.id;
		expect([
			id(' https://repo.hoaxisr.ru/rulesets/srs/youtube.srs '),
			id('https://raw.githubusercontent.com/hoaxisr/rulesets/master/srs/youtube.srs'),
			id('https://raw.githubusercontent.com/SagerNet/sing-geosite/rule-set/geosite-telegram.srs'),
			id('https://raw.githubusercontent.com/SagerNet/sing-geosite/rule-set/geosite-steam.srs'),
			id('https://e.example/rulesets/srs/youtube.srs'),
			id('https://repo.hoaxisr.ru/rulesets/srs/youtube.srs?key=1'),
		]).toEqual(['youtube', 'youtube', undefined, 'steam', undefined, undefined]);
	});
});
