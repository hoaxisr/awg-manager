// Каталог значков FIRC: по имени — адрес картинки. Имена те же, что пишет интерфейс FIRC (tools/icon-registry в его
// репозитории): выбранное здесь видно и там. В пакете картинок нет, их берёт браузер.
const RAW = 'https://raw.githubusercontent.com/';
const QURE = 'https://cdn.jsdelivr.net/gh/Koolson/Qure@b16b260625f873266f6a6a9b88710132774997b8/IconSet/Color/';

/** Наборы, закреплённые на коммите: имя, ушедшее в настройки, картинку не меняет. Без набора в имени — Qure. */
const SOURCES = {
	orz3: 'Orz-3/mini/0e2bab71d8dbe512db9b5e7a9000a5661dd0e327/',
	blackmatrix7: 'blackmatrix7/ios_rule_script/0b6897dc17e0c513d25449c935a9694818e32f0c/icon/',
	dashboard: 'homarr-labs/dashboard-icons/a3b1928ca23eb004d33577c7473474aeb0d58bef/',
	simpleicons: 'simple-icons/simple-icons/7dad6e38d8e8b8081e75d0a6d9a245e4d3f3e097/icons/',
	lucide: 'lucide-icons/lucide/a0a9aa6f81ba6d9edce3d93eef9ca1326d24b3a0/icons/',
};
type Source = keyof typeof SOURCES;

/** Расширение по папке; у остальных наборов папки в имени нет, а картинки — SVG. */
const FOLDERS: Partial<Record<Source, Record<string, string>>> = {
	orz3: { Alpha: 'png', Color: 'png' },
	blackmatrix7: { color: 'png', dark: 'png', mini: 'png', qure: 'png', task: 'png', matrix: 'jpg' },
	dashboard: { png: 'png', svg: 'svg', webp: 'webp' },
};

/** То же правило у `fircd` (`firc_group_icon_ok`) и у `check_icon` модуля shoes. */
const NAME = /^[A-Za-z0-9._+&!-]{1,64}$/;

function split(name: string): [source: Source | null, path: string[]] {
	const dot = name.indexOf('.');
	const source = name.slice(0, dot);
	return dot > 0 && Object.hasOwn(SOURCES, source) ? [source as Source, name.slice(dot + 1).split('!')] : [null, [name]];
}

/** Адрес картинки; `undefined` — в каталоге такого имени быть не может. */
export function catalogUrl(name: string): string | undefined {
	if (!NAME.test(name)) return undefined;
	const [source, path] = split(name);
	if (path.some((part) => /^\.*$/.test(part))) return undefined;
	const file = path.map(encodeURIComponent).join('/');
	if (source === null) return `${QURE}${file}.png`;
	const folders = FOLDERS[source];
	const inFolder = folders !== undefined && path.length > 1 && Object.hasOwn(folders, path[0]);
	if (folders ? !inFolder : path.length > 1) return undefined;
	return `${RAW}${SOURCES[source]}${file}.${folders?.[path[0]] ?? 'svg'}`;
}

/** Имя без набора и папки: его показывают и по нему ищут. */
export const catalogLabel = (name: string): string => split(name)[1].at(-1)!;

/** Наборы, где все картинки чёрные: на тёмном их не видно. */
export const isBlack = (name: string): boolean => /^(simpleicons\.|lucide\.|blackmatrix7\.dark!)/.test(name);
