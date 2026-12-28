import { describe, expect, it } from 'vitest';
import { locale } from '$lib/i18n';
import { iconChoices } from './iconChoices';

const ids = (search = '') => iconChoices(search).flatMap((s) => s.icons.map((x) => x.id));

describe('icons to choose from', () => {
	it('without a search there are the signs, the services and the countries', () => {
		const sections = iconChoices('');
		expect(sections.map((s) => [s.section, s.icons.length])).toEqual([['marks', 10], ['services', 18], ['countries', 17]]);
		expect(sections[1].icons[0]).toEqual({ id: 'youtube', name: 'YouTube (Ютуб)' });
	});

	it('the search knows both languages whatever the panel speaks', () => {
		for (const language of ['ru', 'en'] as const) {
			locale.set(language);
			expect([ids(' Ютуб '), ids('youtube'), ids('Финлян'), ids('finland'), ids('no such')]).toEqual([
				['youtube'],
				['youtube'],
				['flag-fi'],
				['flag-fi'],
				[],
			]);
		}
		expect(iconChoices('finland')[0].icons[0].name).toBe('Finland');
		locale.set('ru');
	});

	it('an extra one is only found, by any of its names, and an offered one does not come twice', () => {
		const extra = [{ id: 'soundcloud', names: ['SoundCloud', 'Саундклауд'] }, { id: 'youtube', names: ['YouTube'] }];
		const found = (search: string) => iconChoices(search, extra).flatMap((s) => s.icons);
		expect(found('').some((x) => x.id === 'soundcloud')).toBe(false);
		expect(found('саунд')).toEqual([{ id: 'soundcloud', name: 'SoundCloud' }]);
		expect(found('youtube').map((x) => x.id)).toEqual(['youtube']);
	});
});
