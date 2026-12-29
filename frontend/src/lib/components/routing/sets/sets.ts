// Готовый набор: кто он, что в него входит и какой список по ссылке — он же.
import { locale, m } from '$lib/i18n';
import { CATALOG } from './catalog.data';

export { CATALOG, POPULAR } from './catalog.data';

/** Разделы, по порядку. */
export const CATEGORIES = {
	social: m.m_sets_social,
	media: m.m_sets_media,
	ai: m.m_sets_ai,
	developer: m.m_sets_developer,
	cloud: m.m_sets_cloud,
	gaming: m.m_sets_gaming,
	restricted: m.m_sets_restricted,
	ads: m.m_sets_ads,
};

export interface ReadySet {
	/** У `shoes` он же тег списка. */
	id: string;
	name: { ru: string; en: string };
	category: keyof typeof CATEGORIES;
	/** Имя значка (`EntityIcon`). */
	icon: string;
	notice?: { ru: string; en: string };
	/** Наборы, которые целиком входят в этот. */
	covers?: string[];
	url: string;
	/** Набор блокируют, а не направляют в туннель. */
	block?: boolean;
	/** Ещё имена файла того же сервиса: по ним чужой список получает значок и имя. */
	also?: string[];
}

export const setById = (id: string): ReadySet | undefined => CATALOG.find((x) => x.id === id);

/** Набор, в который этот уже входит, — из выбранных. */
export const coveredBy = (id: string, ids: string[]): ReadySet | undefined =>
	CATALOG.find((x) => ids.includes(x.id) && x.covers?.includes(id));

/** Подпись набора, отмеченного чужим выбором: он уже входит в выбранный. */
export function lockedBy(id: string, ids: string[]): string | undefined {
	const whole = coveredBy(id, ids);
	return whole && m.m_sets_covered({ title: whole.name[locale.current] });
}

/** Где лежат наборы: у одного источника бывает несколько адресов. */
const SOURCES: [string, RegExp][] = [
	['hoaxisr', /^https:\/\/(?:repo\.hoaxisr\.ru\/rulesets|raw\.githubusercontent\.com\/hoaxisr\/rulesets\/master)\/srs\/([^/?#]+\.srs)$/],
	['sagernet', /^https:\/\/raw\.githubusercontent\.com\/SagerNet\/sing-geosite\/rule-set\/geosite-([^/?#]+\.srs)$/],
];

/** Один ключ — один список: источник и файл; у незнакомого адреса — он сам. */
export function listKey(url: string): string {
	const own = url.trim();
	for (const [source, at] of SOURCES) {
		const file = at.exec(own)?.[1];
		if (file) return `${source}/${file}`;
	}
	return own;
}

export function setOfUrl(url: string): ReadySet | undefined {
	const key = listKey(url);
	return CATALOG.find((x) => listKey(x.url) === key);
}
