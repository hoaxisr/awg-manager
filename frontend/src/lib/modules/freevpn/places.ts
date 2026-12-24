// Города серверов WARP по коду площадки Cloudflare (`colo` в cdn-cgi/trace, код аэропорта).
// Английские названия — cloudflarestatus.com, раздел «Cloudflare Sites and Services», снято 24.12.2026;
// KJA, OVB и SVX там нет — названия по коду аэропорта. Русские — наш перевод.
export const CITIES: Record<string, { ru: string; en: string }> = {
	DME: { ru: 'Москва', en: 'Moscow' },
	LED: { ru: 'Петербург', en: 'Saint Petersburg' },
	KJA: { ru: 'Красноярск', en: 'Krasnoyarsk' },
	OVB: { ru: 'Новосибирск', en: 'Novosibirsk' },
	SVX: { ru: 'Екатеринбург', en: 'Yekaterinburg' },
	ALA: { ru: 'Алматы', en: 'Almaty' },
	AMM: { ru: 'Амман', en: 'Amman' },
	AMS: { ru: 'Амстердам', en: 'Amsterdam' },
	ARN: { ru: 'Стокгольм', en: 'Stockholm' },
	ATH: { ru: 'Афины', en: 'Athens' },
	BAH: { ru: 'Манама', en: 'Manama' },
	BCN: { ru: 'Барселона', en: 'Barcelona' },
	BEG: { ru: 'Белград', en: 'Belgrade' },
	BEY: { ru: 'Бейрут', en: 'Beirut' },
	BRU: { ru: 'Брюссель', en: 'Brussels' },
	BTS: { ru: 'Братислава', en: 'Bratislava' },
	BUD: { ru: 'Будапешт', en: 'Budapest' },
	CDG: { ru: 'Париж', en: 'Paris' },
	CPH: { ru: 'Копенгаген', en: 'Copenhagen' },
	DOH: { ru: 'Доха', en: 'Doha' },
	DUB: { ru: 'Дублин', en: 'Dublin' },
	DUS: { ru: 'Дюссельдорф', en: 'Düsseldorf' },
	DXB: { ru: 'Дубай', en: 'Dubai' },
	DYU: { ru: 'Душанбе', en: 'Dushanbe' },
	EVN: { ru: 'Ереван', en: 'Yerevan' },
	FCO: { ru: 'Рим', en: 'Rome' },
	FRA: { ru: 'Франкфурт', en: 'Frankfurt' },
	FRU: { ru: 'Бишкек', en: 'Bishkek' },
	GOT: { ru: 'Гётеборг', en: 'Gothenburg' },
	GVA: { ru: 'Женева', en: 'Geneva' },
	GYD: { ru: 'Баку', en: 'Baku' },
	HAM: { ru: 'Гамбург', en: 'Hamburg' },
	HEL: { ru: 'Хельсинки', en: 'Helsinki' },
	IST: { ru: 'Стамбул', en: 'Istanbul' },
	KBP: { ru: 'Киев', en: 'Kyiv' },
	KEF: { ru: 'Рейкьявик', en: 'Reykjavík' },
	KIV: { ru: 'Кишинёв', en: 'Chișinău' },
	LCA: { ru: 'Никосия', en: 'Nicosia' },
	LHR: { ru: 'Лондон', en: 'London' },
	LIS: { ru: 'Лиссабон', en: 'Lisbon' },
	LJU: { ru: 'Любляна', en: 'Ljubljana' },
	LUX: { ru: 'Люксембург', en: 'Luxembourg City' },
	MAD: { ru: 'Мадрид', en: 'Madrid' },
	MAN: { ru: 'Манчестер', en: 'Manchester' },
	MRS: { ru: 'Марсель', en: 'Marseille' },
	MSQ: { ru: 'Минск', en: 'Minsk' },
	MUC: { ru: 'Мюнхен', en: 'Munich' },
	MXP: { ru: 'Милан', en: 'Milan' },
	NQZ: { ru: 'Астана', en: 'Astana' },
	OSL: { ru: 'Осло', en: 'Oslo' },
	OTP: { ru: 'Бухарест', en: 'Bucharest' },
	PRG: { ru: 'Прага', en: 'Prague' },
	RIX: { ru: 'Рига', en: 'Riga' },
	RUH: { ru: 'Эр-Рияд', en: 'Riyadh' },
	SKG: { ru: 'Салоники', en: 'Thessaloniki' },
	SKP: { ru: 'Скопье', en: 'Skopje' },
	SOF: { ru: 'София', en: 'Sofia' },
	TBS: { ru: 'Тбилиси', en: 'Tbilisi' },
	TIA: { ru: 'Тирана', en: 'Tirana' },
	TLL: { ru: 'Таллин', en: 'Tallinn' },
	TLV: { ru: 'Тель-Авив', en: 'Tel Aviv' },
	TXL: { ru: 'Берлин', en: 'Berlin' },
	VIE: { ru: 'Вена', en: 'Vienna' },
	VNO: { ru: 'Вильнюс', en: 'Vilnius' },
	WAW: { ru: 'Варшава', en: 'Warsaw' },
	ZAG: { ru: 'Загреб', en: 'Zagreb' },
	ZRH: { ru: 'Цюрих', en: 'Zurich' },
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

function countryName(loc: string, locale: string): string {
	// На не-код `of` бросает RangeError, на незнакомый (у Cloudflare бывают XX и T1) с `none` — undefined.
	if (!/^[A-Z]{2}$/.test(loc)) return '';
	return new Intl.DisplayNames([locale], { type: 'region', fallback: 'none' }).of(loc) ?? '';
}

/** «Хельсинки, Финляндия»; города нет в таблице — «Финляндия · XXX»; ничего не известно — пустая строка. */
export function placeLabel(colo: string, loc: string, locale: string): string {
	const city = cityName(colo, locale);
	const country = countryName(loc, locale);
	if (city) return country ? `${city}, ${country}` : city;
	return [country, colo].filter(Boolean).join(' · ');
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
