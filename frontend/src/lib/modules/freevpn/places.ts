import { countryName } from '$lib/components/routing/proxy/country';
import { CITIES, cityName } from '$lib/utils/cities';

export { CITIES, cityName };

/** Город после «через»: «Москву». Склоняются города на «-а» и «-я», прочие в таблице не меняются. */
export function cityVia(colo: string, locale: string): string {
	const city = cityName(colo, locale);
	return locale === 'ru' ? city.replace(/а$/, 'у').replace(/я$/, 'ю') : city;
}

/** Название страны по коду; не код — пусто. */
export const countryLabel = (code: string, locale: string): string => (/^[A-Z]{2}$/.test(code) ? countryName(code, locale) : '');

/** «Хельсинки, Финляндия»; вне таблицы — код или английское название. Страна города из таблицы известна и так. */
export function placeLabel(colo: string, locale: string, code = CITIES[colo]?.country ?? ''): string {
	const city = cityName(colo, locale) || colo;
	const country = countryLabel(code, locale);
	return [...new Set([city, country])].filter(Boolean).join(', ');
}

/** «Москва, Петербург»; хоть один код без города — пустая строка: без кода его не назвать. */
export function skipCities(codes: string[], locale: string): string {
	const cities = codes.map((code) => cityName(code, locale));
	return cities.every(Boolean) ? cities.join(', ') : '';
}

/** «Москва (DME), Петербург (LED)»; вне таблицы — код. */
export function skipLabel(codes: string[], locale: string): string {
	return codes
		.map((code) => {
			const city = cityName(code, locale);
			return city ? `${city} (${code})` : code;
		})
		.join(', ');
}
