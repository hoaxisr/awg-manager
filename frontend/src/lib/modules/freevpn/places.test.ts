import { describe, expect, it } from 'vitest';
import { CITIES, cityName, cityVia, placeLabel, skipCities, skipLabel } from './places';

describe('freevpn places', () => {
	it('placeLabel names the city with its own country', () => {
		expect(placeLabel('HEL', 'ru')).toBe('Хельсинки, Финляндия');
		expect(placeLabel('HEL', 'en')).toBe('Helsinki, Finland');
		expect(placeLabel('LUX', 'ru')).toBe('Люксембург');
		expect(placeLabel('XXX', 'ru')).toBe('XXX');
		expect(placeLabel('', 'ru')).toBe('');
	});

	it('names a city given in English and takes its country from outside', () => {
		expect(placeLabel('New York', 'ru', 'US')).toBe('Нью-Йорк, Соединенные Штаты');
		expect(placeLabel('Amsterdam', 'ru', 'NL')).toBe('Амстердам, Нидерланды');
		expect(placeLabel('Amsterdam', 'en', 'NL')).toBe('Amsterdam, Netherlands');
		expect(placeLabel('Smallville', 'ru', 'US')).toBe('Smallville, Соединенные Штаты');
		expect(placeLabel('', 'ru', 'JP')).toBe('Япония');
		expect(placeLabel('Amsterdam', 'en', 'nope')).toBe('Amsterdam');
	});

	it('places table has both languages for every code and the five Russian sites', () => {
		for (const [code, city] of Object.entries(CITIES)) {
			expect(code).toMatch(/^[A-Z]{3}$/);
			expect(city.ru, code).toMatch(/^[А-ЯЁ]/);
			expect(city.en, code).toMatch(/^[A-Z]/);
			// Незнакомый код DisplayNames вернул бы как есть.
			expect(placeLabel(code, 'ru'), code).toMatch(/^[А-ЯЁа-яё -]+(, [А-ЯЁа-яё -]+)?$/);
		}
		expect(['DME', 'LED', 'KJA', 'OVB', 'SVX'].map((c) => cityName(c, 'ru'))).toEqual([
			'Москва',
			'Петербург',
			'Красноярск',
			'Новосибирск',
			'Екатеринбург',
		]);
		expect(cityName('XXX', 'ru')).toBe('');
	});

	it('cityVia puts the city after "через"', () => {
		const changed = Object.keys(CITIES)
			.map((c) => [cityName(c, 'ru'), cityVia(c, 'ru')])
			.filter(([city, via]) => city !== via)
			.map(([, via]) => via);
		expect(changed.sort()).toEqual([
			'Астану',
			'Барселону',
			'Братиславу',
			'Варшаву',
			'Вену',
			'Доху',
			'Женеву',
			'Любляну',
			'Манаму',
			'Москву',
			'Никосию',
			'Прагу',
			'Ригу',
			'Софию',
			'Тирану',
		]);
		expect(cityVia('DME', 'en')).toBe('Moscow');
		expect(cityVia('XXX', 'ru')).toBe('');
	});

	it('skipCities names cities only when every one is known', () => {
		expect(skipCities(['DME', 'LED'], 'ru')).toBe('Москва, Петербург');
		expect(skipCities(['DME', 'LED'], 'en')).toBe('Moscow, Saint Petersburg');
		expect(skipCities(['DME', 'XXX'], 'ru')).toBe('');
	});

	it('skipLabel', () => {
		expect(skipLabel(['DME', 'LED'], 'ru')).toBe('Москва (DME), Петербург (LED)');
		expect(skipLabel(['DME', 'XXX'], 'en')).toBe('Moscow (DME), XXX');
		expect(skipLabel([], 'ru')).toBe('');
	});
});
