// Имена значков EntityIcon: знаки, флаги и сервисы. Имя хранится в настройках — у готового значка оно не меняется.
import {
	Ban,
	Bot,
	BriefcaseBusiness,
	Clapperboard,
	FileText,
	Gamepad2,
	Globe,
	House,
	Layers,
	LockKeyhole,
	MessageCircle,
	Shield,
	Zap,
} from 'lucide-svelte';
import { brandIcons } from './brandIcons.gen';
import { catalogUrl, isBlack } from './iconCatalog';

export const MARKS = {
	ban: Ban,
	bot: Bot,
	briefcase: BriefcaseBusiness,
	chat: MessageCircle,
	file: FileText,
	game: Gamepad2,
	globe: Globe,
	home: House,
	layers: Layers,
	lock: LockKeyhole,
	shield: Shield,
	video: Clapperboard,
	zap: Zap,
};

/** Вместо имени, которого здесь нет. */
export const COMMON_ICON = 'layers';

/** Сторона флага: круг вписан в квадрат. */
export const FLAG_SIZE = 18;

/** Заливка и контур; следующий слой — поверх. */
type Layer = readonly [fill: string, d: string];

const size = (n: number) => FLAG_SIZE / n;
const rows = (...fills: string[]): Layer[] =>
	fills.map((fill, i) => [fill, `M0 ${i * size(fills.length)}h${FLAG_SIZE}v${size(fills.length)}H0Z`]);
const columns = (...fills: string[]): Layer[] =>
	fills.map((fill, i) => [fill, `M${i * size(fills.length)} 0h${size(fills.length)}v${FLAG_SIZE}H${i * size(fills.length)}Z`]);
/** Скандинавский крест. */
const cross = (ground: string, ...bars: [fill: string, width: number][]): Layer[] => [
	[ground, `M0 0h${FLAG_SIZE}v${FLAG_SIZE}H0Z`],
	...bars.map(([fill, w]): Layer => [fill, `M0 ${9 - w / 2}h18v${w}H0ZM${7 - w / 2} 0h${w}v18h-${w}Z`]),
];

/** Флаги по коду страны; имя значка — `flag-<код>`. */
export const FLAGS: Record<string, readonly Layer[]> = {
	nl: rows('#AE1C28', '#FFF', '#21468B'),
	de: rows('#111', '#D00', '#FFCE00'),
	fi: cross('#FFF', ['#003580', 4]),
	fr: columns('#002654', '#FFF', '#CE1126'),
	pl: rows('#FFF', '#DC143C'),
	it: columns('#009246', '#FFF', '#CE2B37'),
	se: cross('#006AA7', ['#FECC02', 3.5]),
	no: cross('#BA0C2F', ['#FFF', 5], ['#00205B', 2.5]),
	dk: cross('#C8102E', ['#FFF', 3]),
	ee: rows('#0072CE', '#111', '#FFF'),
	lv: [...rows('#9E3039', '#9E3039'), ['#FFF', 'M0 7.2h18v3.6H0Z']],
	lt: rows('#FDB913', '#006A44', '#C1272D'),
	at: rows('#ED2939', '#FFF', '#ED2939'),
	ch: [...rows('#D52B1E'), ['#FFF', 'M4 7.2h10v3.6H4ZM7.2 4h3.6v10H7.2Z']],
	us: [...rows('#B22234', '#FFF', '#B22234', '#FFF', '#B22234', '#FFF', '#B22234'), ['#3C3B6E', 'M0 0h9v10.3H0Z']],
	gb: [
		...rows('#012169'),
		['#FFF', 'M0 0h3L18 15v3h-3L0 3ZM18 0v3L3 18H0v-3L15 0Z'],
		['#C8102E', 'M0 0h1.2L18 16.8V18h-1.2L0 1.2ZM18 0v1.2L1.2 18H0v-1.2L16.8 0Z'],
		['#FFF', 'M6 0h6v18H6ZM0 6h18v6H0Z'],
		['#C8102E', 'M7.2 0h3.6v18H7.2ZM0 7.2h18v3.6H0Z'],
	],
	ru: rows('#FFF', '#0039A6', '#D52B1E'),
};

const isMark = (name: string): name is keyof typeof MARKS => Object.hasOwn(MARKS, name);
const isFlag = (name: string) => name.startsWith('flag-') && Object.hasOwn(FLAGS, name.slice(5));

export type EntityIconView =
	| { kind: 'mark'; mark: (typeof MARKS)[keyof typeof MARKS] }
	| { kind: 'flag'; layers: readonly Layer[] }
	| { kind: 'brand'; brand: (typeof brandIcons)[string]; dim: boolean }
	| { kind: 'image'; url: string; dim: boolean };

/** Почти чёрный или тёмно-синий знак на тёмной плитке не виден: яркость ниже 0.15 — контраст с ней меньше 3:1. */
function isDim(hex: string): boolean {
	const [r, g, b] = [0, 2, 4].map((i) => (parseInt(hex.slice(i, i + 2), 16) / 255) ** 2.2);
	return 0.2126 * r + 0.7152 * g + 0.0722 * b < 0.15;
}

/** Рисует ли его сама панель; FIRC пишет те же сервисы с заглавной: `Steam`. */
export function isIcon(name: string): boolean {
	const own = name.toLowerCase();
	return isMark(own) || isFlag(own) || Object.hasOwn(brandIcons, own);
}

export function iconView(name = ''): EntityIconView {
	const own = name.toLowerCase();
	if (isFlag(own)) return { kind: 'flag', layers: FLAGS[own.slice(5)] };
	if (isMark(own)) return { kind: 'mark', mark: MARKS[own] };
	if (isIcon(own)) return { kind: 'brand', brand: brandIcons[own], dim: isDim(brandIcons[own].hex) };
	const url = catalogUrl(name);
	return url ? { kind: 'image', url, dim: isBlack(name) } : iconView(COMMON_ICON);
}
