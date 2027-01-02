// Черновик модели маршрутизации: правки меняют только свои ключи, остальное уходит обратно как пришло.
import { isNet } from '$lib/utils/cidr';
import { ascii, hostName } from '$lib/utils/hostName';
import type { Group, Member, Model, Rewrite, Rule, RuleSet, Target } from './api';

export interface Draft {
	model: Model;
	/** `ruleKeys[i]` — номер правила `i` в сохранённой модели; `null` — новое. */
	ruleKeys: (number | null)[];
}

/** Раздел — он же закладка страницы; `model` — место неизвестно. */
export type Place = { section: 'rules' | 'groups' | 'lists' | 'settings' | 'model'; index?: Spot; field?: string };

/** Строка правил: номер правила или «Всё остальное». */
export type Spot = number | 'rest';

export type ProblemKind = 'emptyRule' | 'noTarget' | 'noMembers' | 'noUrl' | 'shortInterval' | 'noDns' | 'dnsIpv6' | 'noPool';

export interface Parsed {
	values: string[];
	errors: { line: number; text: string }[];
}

/** Каталог копий по умолчанию — `RULE_CACHE_DIR` модуля. */
const CACHE_DIR = 'shoes-rules';
/** Чаще хранимые списки не обновляются, секунды — `MIN_CACHED_INTERVAL` модуля. */
const MIN_CACHED_INTERVAL = 6 * 3600;

export function draftOf(base: Model): Draft {
	return { model: base, ruleKeys: base.rules.map((_, i) => i) };
}

/** Порядок ключей не важен, порядок массивов важен; ключ с `undefined` — всё равно что без ключа: в запрос он не попадёт. */
export function sameModel(a: Model, b: Model): boolean {
	return same(a, b);
}

function same(a: unknown, b: unknown): boolean {
	if (Array.isArray(a) && Array.isArray(b)) return a.length === b.length && a.every((x, i) => same(x, b[i]));
	if (!isRecord(a) || !isRecord(b)) return a === b;
	return [...new Set([...Object.keys(a), ...Object.keys(b)])].every((k) => same(a[k], b[k]));
}

function isRecord(v: unknown): v is Record<string, unknown> {
	return typeof v === 'object' && v !== null && !Array.isArray(v);
}

const patch = (d: Draft, changes: Partial<Model>): Draft => ({ ...d, model: { ...d.model, ...changes } });

/** Правило `i` становится на место `to`, остальные сдвигаются. */
export function moveRule(d: Draft, i: number, to: number): Draft {
	if (i === to || to < 0 || to >= d.model.rules.length) return d;
	const move = <T>(list: T[]) => {
		const next = [...list];
		next.splice(to, 0, ...next.splice(i, 1));
		return next;
	};
	return { model: { ...d.model, rules: move(d.model.rules) }, ruleKeys: move(d.ruleKeys) };
}

/** `i === null` — новое правило, в конец. Правку собирать из прежнего правила: `{ ...rule, … }`. */
export function putRule(d: Draft, i: number | null, rule: Rule): Draft {
	if (i === null) return { model: { ...d.model, rules: [...d.model.rules, rule] }, ruleKeys: [...d.ruleKeys, null] };
	return patch(d, { rules: d.model.rules.map((r, n) => (n === i ? rule : r)) });
}

/** Правило до первого поля: направление страница не подставляет. */
export function newRule(): Rule {
	return { sources: [], domains: [], domainSuffixes: [], ipCidrs: [], ruleSets: [], quic: false, target: { tunnel: '' } };
}

export function setRest(d: Draft, rest: Target): Draft {
	return patch(d, { policy: { ...d.model.policy, rest } });
}

/** Выключенный режим направления не держит: иначе группа осталась бы занятой строкой, которую не открыть. Включённый снова
 *  в том же черновике возвращает сохранённое, если его группу не удалили. */
export function policyOf(m: Model, base: Model, enabled: boolean): Model['policy'] {
	const { rest } = base.policy;
	const gone = typeof rest === 'object' && 'group' in rest && !m.groups.some((g) => g.tag === rest.group);
	return { enabled, rest: !enabled || gone ? 'direct' : rest };
}

/** Все направления модели: правил и «Всего остального». */
export function targets(m: Model): [Spot, Target][] {
	return [...m.rules.map((r, i): [Spot, Target] => [i, r.target]), ['rest', m.policy.rest]];
}

export function removeRule(d: Draft, i: number): Draft {
	return keepRules(d, (_, n) => n !== i);
}

function keepRules(d: Draft, keep: (r: Rule, i: number) => boolean): Draft {
	const kept = d.model.rules.map(keep);
	return {
		model: { ...d.model, rules: d.model.rules.filter((_, i) => kept[i]) },
		ruleKeys: d.ruleKeys.filter((_, i) => kept[i]),
	};
}

/** По одному в строке; запятые и пробелы внутри строки тоже разделяют. От `#` в начале слова до конца строки — комментарий. */
function parse(text: string, read: (token: string) => string | null): Parsed {
	const values = new Set<string>();
	const errors: Parsed['errors'] = [];
	text.split('\n').forEach((line, i) => {
		for (const token of line.replace(/(^|\s)#[^]*/, '').split(/[\s,;]+/).filter(Boolean)) {
			const value = read(token);
			if (value === null) errors.push({ line: i + 1, text: token });
			else values.add(value);
		}
	});
	return { values: [...values], errors };
}

export function parseSites(text: string): Parsed {
	return parse(text, site);
}

const PROXY = 'proxy:';
/** Так же подключение роутера называет и модуль: в `via`, `uplink`, узлах и состоянии. */
const IFACE = 'iface:';

/** Участник одной строкой: туннель — его id, подключение роутера — `iface:` и id, прокси — `proxy:` и id. */
export function memberKey(x: Member): string {
	if ('tunnel' in x) return x.tunnel;
	return 'iface' in x ? IFACE + x.iface : PROXY + x.proxy;
}

export function memberOf(key: string): Member {
	const [proxy, iface] = [proxyOf(key), ifaceOf(key)];
	if (proxy !== null) return { proxy };
	return iface === null ? { tunnel: key } : { iface };
}

const after = (key: string, prefix: string) => (key.startsWith(prefix) ? key.slice(prefix.length) : null);

export const proxyOf = (key: string): string | null => after(key, PROXY);
export const ifaceOf = (key: string): string | null => after(key, IFACE);

export type MemberKind = 'tunnel' | 'iface' | 'proxy';

export function kindOf(key: string): MemberKind {
	if (proxyOf(key) !== null) return 'proxy';
	return ifaceOf(key) === null ? 'tunnel' : 'iface';
}

/** Туннели и подключения роутера группы. */
export function groupTunnels(g: Group): string[] {
	return g.members.map(memberKey).filter((key) => proxyOf(key) === null);
}

/** Группа — по тегу: известная меняется на месте, новая — в конец. */
export function putGroup(d: Draft, group: Group): Draft {
	const known = d.model.groups.some((g) => g.tag === group.tag);
	return patch(d, { groups: known ? d.model.groups.map((g) => (g.tag === group.tag ? group : g)) : [...d.model.groups, group] });
}

/** Текст поля → значения. Нетронутое — как пришло: страница такого могла и не принять бы. */
export function edited(text: string, before: string[], read: (text: string) => Parsed): Parsed {
	return text === before.join('\n') ? { values: before, errors: [] } : read(text);
}

function site(token: string): string | null {
	const host = token
		.replace(/^([a-z][a-z0-9+.-]*:)?\/\//i, '')
		.replace(/[/?#].*$/, '')
		.replace(/:\d+$/, '')
		.replace(/^(\*?\.)/, '')
		.replace(/\.$/, '');
	return hostName(host);
}

export function parseNets(text: string): Parsed {
	return parse(text, (token) => (isNet(token) ? token : null));
}

export interface Entries {
	sites: string[];
	nets: string[];
	errors: Parsed['errors'];
}

/** Сайты, адреса и подсети вперемешку. `known` — то, что уже есть в правиле: остаётся на своём месте как есть. */
export function parseEntries(text: string, known: { sites: string[]; nets: string[] } = { sites: [], nets: [] }): Entries {
	const sites = new Set<string>();
	const nets = new Set<string>();
	const { errors } = parse(text, (token) => {
		if (known.nets.includes(token) || (!known.sites.includes(token) && isNet(token))) {
			nets.add(token);
			return token;
		}
		const value = known.sites.includes(token) ? token : site(token);
		if (value !== null) sites.add(value);
		return value;
	});
	return { sites: [...sites], nets: [...nets], errors };
}

export function parseAddresses(text: string): Parsed {
	return parse(text, (token) => (!token.includes('/') && isNet(token) ? token : null));
}

/** Имя своего ответа DNS: `имя`, `*.имя` или звёздочка внутри метки, кроме последней; `null` — не имя. */
export function parsePattern(text: string): string | null {
	const [, subtree = '', name] = /^(\*\.)?(.*)$/.exec(text.trim()) ?? [];
	if (name === undefined) return null;
	if (!name.includes('*')) {
		const host = hostName(name.replace(/\.$/, ''));
		return host && subtree + host;
	}
	if (subtree !== '' || !/^[^*]*\*[^*]*\.[^*]+$/.test(name) || ascii(name) !== name) return null;
	const pattern = name.toLowerCase().replace(/\.$/, '');
	return hostName(pattern.replace('*', 'a')) && pattern;
}

/** Правило без условий; «только QUIC» условием здесь не считается: такое правило ловит весь QUIC. */
export function emptyRule(r: Rule): boolean {
	return [r.sources, r.domains, r.domainSuffixes, r.ipCidrs, r.ruleSets].every((x) => x.length === 0);
}

const indexes = <T>(list: T[], is: (x: T) => boolean): number[] => list.flatMap((x, i) => (is(x) ? [i] : []));

export function listUsers(m: Model, tag: string): number[] {
	return indexes(m.rules, (r) => r.ruleSets.includes(tag));
}

/** Где стоит направление `is`: номера правил и «Всё остальное». */
export function targetUsers(m: Model, is: (t: Target) => boolean): { rules: number[]; rest: boolean } {
	const spots = targets(m).filter(([, t]) => is(t)).map(([spot]) => spot);
	return { rules: spots.filter((s) => s !== 'rest'), rest: spots.includes('rest') };
}

export function groupUsers(m: Model, tag: string): { rules: number[]; rest: boolean } {
	return targetUsers(m, (t) => typeof t === 'object' && 'group' in t && t.group === tag);
}

/** Снимает список с правил; правило, оставшееся без условий, удаляется. `removedRules` — номера в `d`. */
export function removeList(d: Draft, tag: string): { draft: Draft; removedRules: number[] } {
	const without = (r: Rule): Rule => ({ ...r, ruleSets: r.ruleSets.filter((x) => x !== tag) });
	const users = listUsers(d.model, tag);
	const removedRules = users.filter((i) => emptyRule(without(d.model.rules[i])));
	const cleared = patch(d, {
		ruleSets: d.model.ruleSets.filter((s) => s.tag !== tag),
		rules: d.model.rules.map((r, i) => (users.includes(i) ? without(r) : r)),
	});
	return { draft: keepRules(cleared, (_, i) => !removedRules.includes(i)), removedRules };
}

/** `null`, пока на группу есть ссылки: другое направление выбирает пользователь. */
export function removeGroup(d: Draft, tag: string): Draft | null {
	const users = groupUsers(d.model, tag);
	if (users.rules.length > 0 || users.rest) return null;
	return patch(d, { groups: d.model.groups.filter((g) => g.tag !== tag) });
}

/**
 * Действует первый подходящий, поэтому имя встаёт перед более общим: за ним его ответа не было бы. Более точное,
 * которое закрыло бы оно само, остаётся перед ним. Имена, которым нечего делить, порядка не меняют.
 */
export function putRewrite(d: Draft, i: number | null, r: Rewrite): Draft {
	const { rewrites } = d.model;
	if (i !== null && rewrites[i].pattern === r.pattern) return patch(d, { rewrites: rewrites.map((x, n) => (n === i ? r : x)) });
	const others = rewrites.filter((_, n) => n !== i);
	const at = others.findIndex((x) => hides(x.pattern, r.pattern));
	if (at === -1) return patch(d, { rewrites: [...others, r] });
	const rest = others.slice(at);
	const hidden = rest.filter((x) => hides(r.pattern, x.pattern));
	return patch(d, { rewrites: [...others.slice(0, at), ...hidden, r, ...rest.filter((x) => !hidden.includes(x))] });
}

/** Впереди `b` имя `a` забрало бы его ответы. */
const hides = (a: string, b: string) => meet(a, b) && moreGeneral(a, b);

/** Есть имя, которое подходит обоим; `*.x` отвечает и за само `x`. */
function meet(a: string, b: string): boolean {
	const [short, long] = [a, b]
		.map((p) => ({ below: p.startsWith('*.'), labels: p.toLowerCase().replace(/^\*\.|\.$/g, '').split('.').reverse() }))
		.sort((x, y) => x.labels.length - y.labels.length);
	return (
		(short.below || short.labels.length === long.labels.length) && short.labels.every((l, i) => labelsMeet(l, long.labels[i]))
	);
}

/** Метки с одной звёздочкой или без неё. */
function labelsMeet(a: string, b: string): boolean {
	const [[head, tail], [otherHead, otherTail]] = [a.split('*'), b.split('*')];
	if (tail === undefined && otherTail === undefined) return a === b;
	if (tail === undefined) return a.length >= b.length - 1 && a.startsWith(otherHead) && a.endsWith(otherTail);
	if (otherTail === undefined) return labelsMeet(b, a);
	const starts = head.startsWith(otherHead) || otherHead.startsWith(head);
	return starts && (tail.endsWith(otherTail) || otherTail.endsWith(tail));
}

/** Порядок движка: точное имя, потом самое длинное имя со звёздочкой, потом по алфавиту. */
function moreGeneral(a: string, b: string): boolean {
	if (!a.includes('*')) return false;
	return !b.includes('*') || a.length < b.length || (a.length === b.length && a > b);
}

export function removeRewrite(d: Draft, i: number): Draft {
	return patch(d, { rewrites: d.model.rewrites.filter((_, n) => n !== i) });
}

/** `i === null` — новый сервер, в конец. */
export function putDns(d: Draft, i: number | null, server: string): Draft {
	const { dnsServers } = d.model;
	return patch(d, { dnsServers: i === null ? [...dnsServers, server] : dnsServers.map((s, n) => (n === i ? server : s)) });
}

export function removeDns(d: Draft, i: number): Draft {
	return patch(d, { dnsServers: d.model.dnsServers.filter((_, n) => n !== i) });
}

/** Списки с одним адресом и форматом скачиваются один раз: интервал и туннель у них общие, иначе модуль откажет. */
export function saveList(d: Draft, edited: RuleSet): Draft {
	const set = { ...edited, url: edited.url.trim() };
	const { updateInterval, via } = set;
	const twin = (s: RuleSet) => s.url === set.url && s.format === set.format;
	const known = d.model.ruleSets.some((s) => s.tag === set.tag);
	const others = d.model.ruleSets.map((s) => (s.tag === set.tag ? set : twin(s) ? { ...s, updateInterval, via } : s));
	return patch(d, { ruleSets: known ? others : [...others, set] });
}

/** Формат по имени файла в ссылке; `null` — по ней не видно. */
export function formatOf(url: string): RuleSet['format'] | null {
	const [, format] = /\.(srs|json)$/i.exec(new URL(listUrl(url) ?? 'x:').pathname) ?? [];
	return (format?.toLowerCase() as RuleSet['format'] | undefined) ?? null;
}

/** Ссылка в том виде, в каком её примет модуль; `null` — не ссылка. Переписывается только то, чего он не принял бы. */
export function listUrl(text: string): string | null {
	const url = text.trim();
	if (!/^https?:\/\/[^\s/]\S*$/i.test(url) || !URL.canParse(url)) return null;
	return /^https?:\/\/[\x21-\x7e]+$/.test(url) ? url : new URL(url).href;
}

/** Списки с тем же адресом; формат ещё не известен — с любым. */
export function twinsOf(m: Model, url: string, format: RuleSet['format'] | null, exceptTag?: string): RuleSet[] {
	const own = listUrl(url) ?? url.trim();
	return m.ruleSets.filter((s) => s.url === own && (format === null || s.format === format) && s.tag !== exceptTag);
}

/** Хвост случайный: выбор в удалённой группе модуль хранит по тегу, и новая группа с тем же тегом его унаследовала бы. */
export function newTag(prefix: 'list' | 'group', taken: string[]): string {
	let tag: string;
	do tag = `${prefix}-${crypto.getRandomValues(new Uint32Array(1))[0].toString(36)}`;
	while (taken.includes(tag));
	return tag;
}

/** Каталог, заданный не здесь, не трогается: снять и поставить галочку — вернуть его. */
export function setCache(d: Draft, on: boolean, base: Model): Draft {
	return patch(d, { ruleCacheDir: on ? (d.model.ruleCacheDir ?? base.ruleCacheDir ?? CACHE_DIR) : null });
}

/** Сохранение перезапустит движок, и соединения через него прервутся; прочее он берёт на ходу — `apply_kind` модуля. */
export function restarts(from: Model, to: Model): boolean {
	const pools = (m: Model) => m.fakeIp.enabled && m.fakeIp;
	return from.ruleCacheDir !== to.ruleCacheDir || !same(pools(from), pools(to));
}

/** Подсказки до отправки; остальное называет модуль (`details.field`). */
export function problems(m: Model): { place: Place; kind: ProblemKind }[] {
	const found: { place: Place; kind: ProblemKind }[] = [];
	for (const [index, target] of targets(m)) {
		const r = index === 'rest' ? null : m.rules[index];
		// Правило «весь QUIC» модуль принимает.
		if (r && emptyRule(r) && !r.quic) found.push({ place: { section: 'rules', index }, kind: 'emptyRule' });
		if (noTarget(target)) found.push({ place: { section: 'rules', index, field: 'target' }, kind: 'noTarget' });
	}
	m.groups.forEach((g, index) => {
		if (g.members.length === 0) found.push({ place: { section: 'groups', index, field: 'members' }, kind: 'noMembers' });
	});
	m.ruleSets.forEach((s, index) => {
		if (s.url.trim() === '') found.push({ place: { section: 'lists', index, field: 'url' }, kind: 'noUrl' });
		if (m.ruleCacheDir !== null && tooOften(s.updateInterval)) {
			found.push({ place: { section: 'lists', index, field: 'updateInterval' }, kind: 'shortInterval' });
		}
	});
	if (m.dnsServers.length === 0) found.push({ place: { section: 'settings', field: 'dnsServers' }, kind: 'noDns' });
	// Имя для TLS движок берёт из URL вместе со скобками, и с таким именем не соединяется (BEHAVIOR.md, B67).
	if (m.dnsServers.some((s) => /^(https|tls|h3):\/\/[^/?#]*\[/.test(s))) {
		found.push({ place: { section: 'settings', field: 'dnsServers' }, kind: 'dnsIpv6' });
	}
	// Выключенные диапазоны модуль не читает.
	if (m.fakeIp.enabled && m.fakeIp.ipv4Range === '') found.push({ place: { section: 'settings', field: 'fakeIp.ipv4Range' }, kind: 'noPool' });
	return found;
}

/** Направление ещё не выбрано — пустой id или тег группы. */
export function noTarget(t: Target): boolean {
	return typeof t === 'object' && Object.values(t)[0] === '';
}

const UNIT: Record<string, number> = { s: 1, m: 60, h: 3600, d: 86400 };

/** Чаще, чем можно, пока копии хранятся на диске. */
export function tooOften(interval: string | null): boolean {
	const [, number, unit] = /^(\d+)([smhd])$/.exec(interval ?? '') ?? [];
	return number !== undefined && Number(number) * UNIT[unit] < MIN_CACHED_INTERVAL;
}

const ROWS: Record<string, Place['section']> = { rules: 'rules', groups: 'groups', ruleSets: 'lists' };

/** Место из `details.field` модуля. Номер — в отправленной модели, то есть строка черновика на миг отправки. */
export function fieldPlace(field: string | undefined): Place {
	if (/^policy\.rest(\.|$)/.test(field ?? '')) return { section: 'rules', index: 'rest', field: 'target' };
	const [, list, index, own] = /^(rules|groups|ruleSets|rewrites)\[(\d+)\](?:\.(\w+))?$/.exec(field ?? '') ?? [];
	if (list === 'rewrites') return { section: 'settings', index: Number(index), field: own ? `rewrites.${own}` : 'rewrites' };
	if (list) return { section: ROWS[list], index: Number(index), ...(own ? { field: own } : {}) };
	switch (field) {
		case 'dnsServers':
		case 'fakeIp.ipv4Range':
		case 'fakeIp.ipv6Range':
		case 'ruleCacheDir':
			return { section: 'settings', field };
		default:
			return { section: 'model' };
	}
}
