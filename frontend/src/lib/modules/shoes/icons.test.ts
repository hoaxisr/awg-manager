import { describe, expect, it } from 'vitest';
import { iconChoices } from '$lib/components/routing/iconChoices';
import { brandIcons } from '$lib/components/ui/brandIcons.gen';
import { isIcon } from '$lib/components/ui/entityIcons';
import type { RuleSet } from './api';
import { CATALOG } from './catalog';
import { model, rule } from './fixtures.test-helper';
import { listIcon, ruleIcons, SET_ICONS } from './icons';

const ids = (search = '') => iconChoices(search, SET_ICONS).flatMap((s) => s.icons.map((x) => x.id));
const url = (id: string) => CATALOG.find((x) => x.id === id)!.url;
const list = (tag: string, address: string): RuleSet => ({ tag, url: address, format: 'srs', updateInterval: null, via: null });

describe('shoes icons', () => {
	it('every offered icon and every icon of the ready sets exists; no service is drawn for nothing', () => {
		const used = new Set([...ids(), ...CATALOG.map((x) => x.icon)]);
		expect([...used].filter((x) => !isIcon(x))).toEqual([]);
		expect(Object.keys(brandIcons).filter((x) => !used.has(x))).toEqual([]);
	});

	it('a service of a ready set that is not offered is still found, once', () => {
		expect([ids().includes('soundcloud'), ids('soundcloud'), ids('spotify'), ids('youtube')]).toEqual([false, ['soundcloud'], ['spotify'], ['youtube']]);
	});

	it('a list is known by its address', () => {
		expect([listIcon(` ${url('youtube')} `), listIcon(url('ads')), listIcon('https://e.example/my.srs'), listIcon('')]).toEqual([
			'youtube',
			'ban',
			'file',
			'file',
		]);
	});

	it('a rule has the icons of its lists: three at most, each once', () => {
		const names = ['youtube', 'instagram', 'discord', 'telegram'];
		const m = model({ ruleSets: [...names.map((x) => list(x, url(x))), list('own', 'https://e.example/1'), list('own2', 'https://e.example/2')] });
		const icons = (...ruleSets: string[]) => ruleIcons(rule({ ruleSets }), m);
		expect(icons(...names)).toEqual(['youtube', 'instagram', 'discord']);
		expect(icons('own', 'own2', 'telegram')).toEqual(['file', 'telegram']);
		expect([icons(), icons('gone')]).toEqual([['globe'], ['globe']]);
		expect(ruleIcons(rule({ ruleSets: ['youtube'], target: 'block' }), m)).toEqual(['ban']);
	});
});
