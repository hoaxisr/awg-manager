import { describe, expect, it } from 'vitest';
import type { RuleSet } from './api';
import { addFromCatalog, addSets, CATALOG } from './catalog';
import { model, rule } from './fixtures.test-helper';
import { draftOf } from './model';

const TO = { tunnel: 't-1' };
const of = (id: string) => CATALOG.find((x) => x.id === id)!;
const list = (tag: string, url: string): RuleSet => ({ tag, title: 'Мой', url, format: 'srs', updateInterval: '7d', via: 't-9' });

describe('shoes ready sets', () => {
	it('every catalog id is a valid tag and every url is https and unique', () => {
		expect(CATALOG).toHaveLength(78);
		for (const { id, url } of CATALOG) {
			expect(id).toMatch(/^[A-Za-z0-9_-]{1,32}$/);
			expect(url).toMatch(/^https:\/\/\S+\.srs$/);
		}
		expect(new Set(CATALOG.map((x) => x.id)).size).toBe(78);
		expect(new Set(CATALOG.map((x) => x.url)).size).toBe(78);
	});

	it('a composite names only sets that are here; the subnets that need a route each are not', () => {
		const covers = CATALOG.flatMap((x) => x.covers ?? []);
		expect(covers.length).toBeGreaterThan(0);
		expect(covers.filter((id) => !of(id))).toEqual([]);
		expect(of('rknasnblock')).toBeUndefined();
	});

	it('lists are titled and one rule with them goes to the end', () => {
		const d = draftOf(model({ rules: [rule({ domains: ['a.example'] })] }));
		const next = addFromCatalog(d, ['youtube', 'telegram'], TO, 't-2');
		expect(next.model.ruleSets).toEqual([
			{ tag: 'telegram', title: 'Telegram', url: of('telegram').url, format: 'srs', updateInterval: '1d', via: 't-2' },
			{ tag: 'youtube', title: 'YouTube', url: of('youtube').url, format: 'srs', updateInterval: '1d', via: 't-2' },
		]);
		expect(next.model.rules).toEqual([d.model.rules[0], rule({ ruleSets: ['telegram', 'youtube'], target: TO })]);
		expect(next.ruleKeys).toEqual([0, null]);
	});

	it('addFromCatalog reuses a list with the same address and adds one rule', () => {
		const own = list('mine', of('telegram').url);
		const next = addFromCatalog(draftOf(model({ ruleSets: [own] })), ['telegram'], TO, null);
		expect(next.model.ruleSets).toEqual([own]);
		expect(next.model.rules).toEqual([rule({ ruleSets: ['mine'], target: TO })]);
	});

	it('a tag taken by another list is not taken over', () => {
		const other = list('telegram', 'https://e.example/other.srs');
		const { draft, tags } = addSets(draftOf(model({ ruleSets: [other] })), ['telegram'], null);
		expect(draft.model.ruleSets[0]).toEqual(other);
		expect(tags.get('telegram')).toBe(draft.model.ruleSets[1].tag);
		expect(tags.get('telegram')).not.toBe('telegram');
	});

	it('the blocking set gets its own block rule', () => {
		const next = addFromCatalog(draftOf(model()), ['telegram', 'ads'], TO, null);
		expect(next.model.rules).toEqual([rule({ ruleSets: ['ads'], target: 'block' }), rule({ ruleSets: ['telegram'], target: TO })]);
	});

	it('nothing is added without a direction', () => {
		const d = draftOf(model());
		expect(addFromCatalog(d, ['telegram', 'ads'], { tunnel: '' }, null)).toBe(d);
		// Одной блокировке направление не нужно.
		expect(addFromCatalog(d, ['ads'], { tunnel: '' }, null).model.rules).toEqual([rule({ ruleSets: ['ads'], target: 'block' })]);
	});

	it('a set that is part of a chosen one is not downloaded a second time', () => {
		const next = addFromCatalog(draftOf(model()), ['google', 'youtube'], TO, null);
		expect(next.model.ruleSets.map((x) => x.tag)).toEqual(['google']);
	});
});
