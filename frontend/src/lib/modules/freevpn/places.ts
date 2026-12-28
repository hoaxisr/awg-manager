import { CITIES, cityName } from '$lib/utils/cities';

export { CITIES, cityName };

/** Город после «через»: «Москву». Склоняются города на «-а» и «-я», прочие в таблице не меняются. */
export function cityVia(colo: string, locale: string): string {
	const city = cityName(colo, locale);
	return locale === 'ru' ? city.replace(/а$/, 'у').replace(/я$/, 'ю') : city;
}

/** «Хельсинки, Финляндия»; вне таблицы — код. */
export function placeLabel(colo: string, locale: string): string {
	const city = cityName(colo, locale);
	if (!city) return colo;
	const country = new Intl.DisplayNames([locale], { type: 'region' }).of(CITIES[colo].country);
	return country === city ? city : `${city}, ${country}`;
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
