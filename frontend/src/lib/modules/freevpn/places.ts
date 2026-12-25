// Города серверов WARP по коду площадки Cloudflare (`colo` в cdn-cgi/trace, код аэропорта).
// Английские названия — cloudflarestatus.com, раздел «Cloudflare Sites and Services», снято 24.12.2026;
// KJA, OVB и SVX там нет — названия по коду аэропорта. Русские — наш перевод.
// `country` — страна города, ISO 3166-1.
export const CITIES: Record<string, { country: string; ru: string; en: string }> = {
	DME: { country: 'RU', ru: 'Москва', en: 'Moscow' },
	LED: { country: 'RU', ru: 'Петербург', en: 'Saint Petersburg' },
	KJA: { country: 'RU', ru: 'Красноярск', en: 'Krasnoyarsk' },
	OVB: { country: 'RU', ru: 'Новосибирск', en: 'Novosibirsk' },
	SVX: { country: 'RU', ru: 'Екатеринбург', en: 'Yekaterinburg' },
	ALA: { country: 'KZ', ru: 'Алматы', en: 'Almaty' },
	AMM: { country: 'JO', ru: 'Амман', en: 'Amman' },
	AMS: { country: 'NL', ru: 'Амстердам', en: 'Amsterdam' },
	ARN: { country: 'SE', ru: 'Стокгольм', en: 'Stockholm' },
	ATH: { country: 'GR', ru: 'Афины', en: 'Athens' },
	BAH: { country: 'BH', ru: 'Манама', en: 'Manama' },
	BCN: { country: 'ES', ru: 'Барселона', en: 'Barcelona' },
	BEG: { country: 'RS', ru: 'Белград', en: 'Belgrade' },
	BEY: { country: 'LB', ru: 'Бейрут', en: 'Beirut' },
	BRU: { country: 'BE', ru: 'Брюссель', en: 'Brussels' },
	BTS: { country: 'SK', ru: 'Братислава', en: 'Bratislava' },
	BUD: { country: 'HU', ru: 'Будапешт', en: 'Budapest' },
	CDG: { country: 'FR', ru: 'Париж', en: 'Paris' },
	CPH: { country: 'DK', ru: 'Копенгаген', en: 'Copenhagen' },
	DOH: { country: 'QA', ru: 'Доха', en: 'Doha' },
	DUB: { country: 'IE', ru: 'Дублин', en: 'Dublin' },
	DUS: { country: 'DE', ru: 'Дюссельдорф', en: 'Düsseldorf' },
	DXB: { country: 'AE', ru: 'Дубай', en: 'Dubai' },
	DYU: { country: 'TJ', ru: 'Душанбе', en: 'Dushanbe' },
	EVN: { country: 'AM', ru: 'Ереван', en: 'Yerevan' },
	FCO: { country: 'IT', ru: 'Рим', en: 'Rome' },
	FRA: { country: 'DE', ru: 'Франкфурт', en: 'Frankfurt' },
	FRU: { country: 'KG', ru: 'Бишкек', en: 'Bishkek' },
	GOT: { country: 'SE', ru: 'Гётеборг', en: 'Gothenburg' },
	GVA: { country: 'CH', ru: 'Женева', en: 'Geneva' },
	GYD: { country: 'AZ', ru: 'Баку', en: 'Baku' },
	HAM: { country: 'DE', ru: 'Гамбург', en: 'Hamburg' },
	HEL: { country: 'FI', ru: 'Хельсинки', en: 'Helsinki' },
	IST: { country: 'TR', ru: 'Стамбул', en: 'Istanbul' },
	KBP: { country: 'UA', ru: 'Киев', en: 'Kyiv' },
	KEF: { country: 'IS', ru: 'Рейкьявик', en: 'Reykjavík' },
	KIV: { country: 'MD', ru: 'Кишинёв', en: 'Chișinău' },
	LCA: { country: 'CY', ru: 'Никосия', en: 'Nicosia' },
	LHR: { country: 'GB', ru: 'Лондон', en: 'London' },
	LIS: { country: 'PT', ru: 'Лиссабон', en: 'Lisbon' },
	LJU: { country: 'SI', ru: 'Любляна', en: 'Ljubljana' },
	LUX: { country: 'LU', ru: 'Люксембург', en: 'Luxembourg City' },
	MAD: { country: 'ES', ru: 'Мадрид', en: 'Madrid' },
	MAN: { country: 'GB', ru: 'Манчестер', en: 'Manchester' },
	MRS: { country: 'FR', ru: 'Марсель', en: 'Marseille' },
	MSQ: { country: 'BY', ru: 'Минск', en: 'Minsk' },
	MUC: { country: 'DE', ru: 'Мюнхен', en: 'Munich' },
	MXP: { country: 'IT', ru: 'Милан', en: 'Milan' },
	NQZ: { country: 'KZ', ru: 'Астана', en: 'Astana' },
	OSL: { country: 'NO', ru: 'Осло', en: 'Oslo' },
	OTP: { country: 'RO', ru: 'Бухарест', en: 'Bucharest' },
	PRG: { country: 'CZ', ru: 'Прага', en: 'Prague' },
	RIX: { country: 'LV', ru: 'Рига', en: 'Riga' },
	RUH: { country: 'SA', ru: 'Эр-Рияд', en: 'Riyadh' },
	SKG: { country: 'GR', ru: 'Салоники', en: 'Thessaloniki' },
	SKP: { country: 'MK', ru: 'Скопье', en: 'Skopje' },
	SOF: { country: 'BG', ru: 'София', en: 'Sofia' },
	TBS: { country: 'GE', ru: 'Тбилиси', en: 'Tbilisi' },
	TIA: { country: 'AL', ru: 'Тирана', en: 'Tirana' },
	TLL: { country: 'EE', ru: 'Таллин', en: 'Tallinn' },
	TLV: { country: 'IL', ru: 'Тель-Авив', en: 'Tel Aviv' },
	TXL: { country: 'DE', ru: 'Берлин', en: 'Berlin' },
	VIE: { country: 'AT', ru: 'Вена', en: 'Vienna' },
	VNO: { country: 'LT', ru: 'Вильнюс', en: 'Vilnius' },
	WAW: { country: 'PL', ru: 'Варшава', en: 'Warsaw' },
	ZAG: { country: 'HR', ru: 'Загреб', en: 'Zagreb' },
	ZRH: { country: 'CH', ru: 'Цюрих', en: 'Zurich' },
};

/** Пустая строка — города в таблице нет. */
export function cityName(colo: string, locale: string): string {
	const city = CITIES[colo];
	if (!city) return '';
	return locale === 'ru' ? city.ru : city.en;
}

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
