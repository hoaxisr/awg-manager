import { describe, expect, it } from 'vitest';
import { countryName, countryOf, flagEmoji } from './country';

describe('страна узла по имени', () => {
	// Мутации: не убирать флаг из имени; читать код из середины слова; принять «GB» за Британию.
	it('takes the flag emoji out of the name', () => {
		expect(countryOf('🇳🇱 Амстердам')).toEqual({ code: 'NL', name: 'Амстердам' });
		expect(countryOf('🇩🇪')).toEqual({ code: 'DE', name: '🇩🇪' });
		expect(flagEmoji('NL')).toBe('🇳🇱');
	});

	it('takes a code standing as its own word', () => {
		expect(countryOf('NL-3 Амстердам').code).toBe('NL');
		expect(countryOf('[DE] Франкфурт').code).toBe('DE');
		expect(countryOf('UK | London').code).toBe('GB');
		expect(countryOf('Осталось 12 GB').code).toBeNull();
		expect(countryOf('NLD-3').code).toBeNull();
		expect(countryOf('de-1').code).toBeNull();
		expect(countryOf('XQ-1').code).toBeNull();
	});

	it('takes a country named in either language', () => {
		expect(countryOf('Нидерланды 2').code).toBe('NL');
		expect(countryOf('fast germany').code).toBe('DE');
		expect(countryOf('Южный Судан').code).toBe('SS');
		expect(countryOf('Мальтийская связка').code).toBeNull();
		expect(countryOf('мой сервер')).toEqual({ code: null, name: 'мой сервер' });
		expect(countryName('FI', 'ru')).toBe('Финляндия');
	});
});
