#!/usr/bin/env node
// Готовые наборы сайтов экрана маршрутизации shoes: из каталога панели 2.x в данные модуля.
//
//   node frontend/scripts/generate-shoes-catalog.mjs internal/presets/defaults.json
//
// Берутся наборы ровно с одной ссылкой на .srs. Останавливается, если набор модуль не принял бы или список
// скачивался бы дважды: id — тег списка, адрес — свой у каждого.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const OUT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../src/lib/modules/shoes/catalog.data.ts');

/** Десятки тысяч подсетей: каждой нужен свой маршрут роутера, а их отведено 2000. */
const EXCLUDED = ['rknasnblock'];

/** Рубрики экрана (`catalog.ts`). */
const CATEGORIES = ['ads', 'ai', 'cloud', 'developer', 'gaming', 'media', 'restricted', 'social'];

/** В 2.x это одна рубрика `block`, хотя блокируют из неё только рекламу. */
const CATEGORY = { ads: 'ads', porn: 'restricted', rkn: 'restricted', 'unavailable-in-russia': 'restricted' };

/** Значок (EntityIcon), если в 2.x он не знак сервиса. У остальных — `iconSlug` как есть. */
const ICONS = {
	'lucide-sparkles': 'bot',
	'lucide-circle-slash': 'ban',
	'lucide-lock': 'lock',
	'lucide-globe-lock': 'lock',
	rkn: 'lock',
	'lucide-briefcase-business': 'briefcase',
	'lucide-gamepad-2': 'game',
	'lucide-film': 'video',
};

/** Название, если в каталоге 2.x оно не имя собственное. */
const NAMES = {
	ads: { ru: 'Реклама и трекеры', en: 'Ads and trackers' },
	'category-ai': { ru: 'Все сервисы ИИ', en: 'All AI services' },
	'category-games': { ru: 'Все игры', en: 'All games' },
	'category-media': { ru: 'Все медиа', en: 'All media' },
	meta: { ru: 'Meta — все сервисы', en: 'Meta — all services' },
	porn: { ru: 'Для взрослых (18+)', en: 'Adult content (18+)' },
	rkn: { ru: 'Заблокировано в России', en: 'Blocked in Russia' },
	'unavailable-in-russia': { ru: 'Недоступно из России', en: 'Unavailable from Russia' },
};

/** Пояснения: в 2.x они словами sing-box. `null` — название говорит всё. */
const NOTICES = {
	ads: { ru: 'Заблокируется отдельным правилом', en: 'Blocked by a rule of its own' },
	bungie: {
		ru: 'Destiny 2 и Marathon. Серверами PlayFab из набора пользуются и другие игры.',
		en: 'Destiny 2 and Marathon. Other games use the PlayFab servers of the set too.',
	},
	'category-ai': {
		ru: 'ChatGPT, Claude, Gemini, Perplexity и другие, кроме китайских',
		en: 'ChatGPT, Claude, Gemini, Perplexity and others, except Chinese ones',
	},
	'category-games': {
		ru: 'Steam, Epic, PlayStation, Xbox, Nintendo, Blizzard и другие',
		en: 'Steam, Epic, PlayStation, Xbox, Nintendo, Blizzard and others',
	},
	'category-media': { ru: 'Netflix, Disney+, HBO, Spotify, Twitch и другие', en: 'Netflix, Disney+, HBO, Spotify, Twitch and others' },
	cloudflare: {
		ru: 'Все сайты на серверах Cloudflare — это заметная часть интернета',
		en: 'All sites on Cloudflare servers, a noticeable part of the internet',
	},
	meta: { ru: 'Facebook, Instagram, Threads, WhatsApp', en: 'Facebook, Instagram, Threads, WhatsApp' },
	porn: null,
	rkn: { ru: 'Больше 90 000 сайтов', en: 'More than 90,000 sites' },
};

function fail(text) {
	console.error(text);
	process.exit(1);
}

const [source] = process.argv.slice(2);
if (!source) fail('Укажите каталог: internal/presets/defaults.json');

const presets = JSON.parse(fs.readFileSync(source, 'utf8')).filter((p) => p.engines.singbox && !EXCLUDED.includes(p.id));
const ids = new Set(presets.map((p) => p.id));
const urls = new Map();

const items = presets.map((p) => {
	if (!/^[A-Za-z0-9_-]{1,32}$/.test(p.id)) fail(`${p.id}: такой тег модуль не примет`);
	const lists = p.engines.singbox.ruleSets ?? [];
	if (lists.length !== 1) fail(`${p.id}: ссылок ${lists.length}, нужна одна`);
	const [{ url }] = lists;
	if (!/^https:\/\/\S+\.srs$/.test(url)) fail(`${p.id}: не https-ссылка на .srs: ${url}`);
	if (urls.has(url)) fail(`${p.id}: тот же адрес у ${urls.get(url)}`);
	urls.set(url, p.id);
	const category = CATEGORY[p.id] ?? p.category;
	if (!CATEGORIES.includes(category)) fail(`${p.id}: рубрики ${category} на экране нет`);
	if (!NAMES[p.id] && /[^\x20-\x7e]/.test(p.name)) fail(`${p.id}: нет перевода названия «${p.name}»`);
	if (p.notice && NOTICES[p.id] === undefined) fail(`${p.id}: нет своего пояснения вместо «${p.notice}»`);
	const icon = ICONS[p.iconSlug] ?? p.iconSlug;
	if (!/^[a-z0-9]+$/.test(icon ?? '')) fail(`${p.id}: значка ${icon} на экране нет`);
	const covers = (p.covers ?? []).filter((id) => ids.has(id));
	return {
		id: p.id,
		name: NAMES[p.id] ?? { ru: p.name, en: p.name },
		category,
		icon,
		...(NOTICES[p.id] ? { notice: NOTICES[p.id] } : {}),
		...(covers.length > 0 ? { covers } : {}),
		url,
		...(p.engines.singbox.action === 'reject' ? { block: true } : {}),
	};
});
for (const id of [NAMES, NOTICES, CATEGORY].flatMap(Object.keys)) if (!ids.has(id)) fail(`${id}: такого набора больше нет`);

const text = (v) => {
	if (Array.isArray(v)) return `[${v.map(text).join(', ')}]`;
	if (typeof v === 'object') return `{ ${Object.entries(v).map(([k, x]) => `${k}: ${text(x)}`).join(', ')} }`;
	return typeof v === 'string' ? `'${v.replace(/[\\']/g, '\\$&')}'` : String(v);
};
fs.writeFileSync(
	OUT,
	`// Порождён scripts/generate-shoes-catalog.mjs из internal/presets/defaults.json. Руками не правится.
import type { CatalogItem } from './catalog';

export const CATALOG: readonly CatalogItem[] = [
${items.map((x) => `\t${text(x)},`).join('\n')}
];
`,
);
console.log(`${items.length} наборов: ${path.relative(process.cwd(), OUT)}`);
