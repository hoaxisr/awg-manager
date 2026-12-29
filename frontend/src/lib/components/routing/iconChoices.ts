// Значки, из которых выбирают, и поиск по ним.
import { m } from '$lib/i18n';

/** Подписи: по ним же и ищут, на обоих языках. */
type Names = Record<string, typeof m.icon_video>;

const MARKS: Names = {
	video: m.icon_video,
	zap: m.icon_zap,
	shield: m.icon_shield,
	globe: m.icon_globe,
	bot: m.icon_bot,
	game: m.icon_game,
	chat: m.icon_chat,
	home: m.icon_home,
	lock: m.icon_lock,
	layers: m.icon_layers,
};

const SERVICES: Names = {
	youtube: m.icon_youtube,
	instagram: m.icon_instagram,
	telegram: m.icon_telegram,
	discord: m.icon_discord,
	tiktok: m.icon_tiktok,
	facebook: m.icon_facebook,
	x: m.icon_x,
	whatsapp: m.icon_whatsapp,
	netflix: m.icon_netflix,
	spotify: m.icon_spotify,
	twitch: m.icon_twitch,
	steam: m.icon_steam,
	openai: m.icon_openai,
	anthropic: m.icon_anthropic,
	googlegemini: m.icon_googlegemini,
	github: m.icon_github,
	google: m.icon_google,
	apple: m.icon_apple,
};

const COUNTRIES: Names = {
	'flag-nl': m.icon_flag_nl,
	'flag-de': m.icon_flag_de,
	'flag-fi': m.icon_flag_fi,
	'flag-fr': m.icon_flag_fr,
	'flag-pl': m.icon_flag_pl,
	'flag-it': m.icon_flag_it,
	'flag-se': m.icon_flag_se,
	'flag-no': m.icon_flag_no,
	'flag-dk': m.icon_flag_dk,
	'flag-ee': m.icon_flag_ee,
	'flag-lv': m.icon_flag_lv,
	'flag-lt': m.icon_flag_lt,
	'flag-at': m.icon_flag_at,
	'flag-ch': m.icon_flag_ch,
	'flag-gb': m.icon_flag_gb,
	'flag-us': m.icon_flag_us,
	'flag-ru': m.icon_flag_ru,
};

/** Имя сервиса по его значку — как его пишет сам сервис, без русского прочтения для поиска. */
export const serviceName = (icon: string): string | undefined =>
	Object.hasOwn(SERVICES, icon) ? SERVICES[icon]({}, { locale: 'en' }) : undefined;

export interface IconChoice {
	id: string;
	name: string;
}

/** Сервис, которого нет среди предлагаемых: показывает его только поиск. */
export interface ExtraIcon {
	id: string;
	/** Первое показывается, ищут по всем. */
	names: string[];
}

/** Значки для выбора по разделам; пустых разделов нет. */
export function iconChoices(search: string, extra: ExtraIcon[] = []): { section: 'marks' | 'services' | 'countries'; icons: IconChoice[] }[] {
	const word = search.trim().toLowerCase();
	const fits = (...names: string[]) => names.some((name) => name.toLowerCase().includes(word));
	const pick = (names: Names): IconChoice[] =>
		Object.entries(names)
			.filter(([id, name]) => fits(id, name({}, { locale: 'ru' }), name({}, { locale: 'en' })))
			.map(([id, name]) => ({ id, name: name() }));
	const found = word === '' ? [] : extra.filter((x) => !(x.id in SERVICES) && fits(x.id, ...x.names));
	return [
		{ section: 'marks' as const, icons: pick(MARKS) },
		{ section: 'services' as const, icons: [...pick(SERVICES), ...found.map(({ id, names }) => ({ id, name: names[0] }))] },
		{ section: 'countries' as const, icons: pick(COUNTRIES) },
	].filter((s) => s.icons.length > 0);
}
