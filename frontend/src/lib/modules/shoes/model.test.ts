// @vitest-environment node
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Model, Rule } from './api';
import { members, model, rule } from './fixtures.test-helper';
import {
	parseAddresses,
	parseEntries,
	putDns,
	parsePattern,
	putRewrite,
	removeRewrite,
	draftOf,
	emptyRule,
	fieldPlace,
	groupUsers,
	listUsers,
	moveRule,
	newTag,
	parseNets,
	parseSites,
	problems,
	putRule,
	removeDns,
	removeGroup,
	removeList,
	removeRule,
	saveList,
	sameModel,
	setCache,
	twinsOf,
	type Draft,
	type Place,
} from './model';

const set = (tag: string, changes: Partial<Model['ruleSets'][number]> = {}): Model['ruleSets'][number] => ({
	tag,
	url: `https://e.example/${tag}`,
	format: 'srs',
	updateInterval: '1d',
	via: null,
	...changes,
});

/** Модель с ключами, которых страница не знает, на каждом уровне. */
const withForeign = {
	...model(),
	future: { a: [1] },
	rules: [
		{ ...rule({ domainSuffixes: ['a.example'], domains: ['exact.example'] }), note: 'r0' },
		{ ...rule({ sources: ['192.168.1.5'], ruleSets: ['ads', 'tg'], quic: true, target: { tunnel: 't-a' } }), note: 'r1' },
		{ ...rule({ ruleSets: ['ads'], target: 'block' }), note: 'r2' },
	],
	groups: [{ tag: 'g', title: 'G', kind: 'selector', members: members('t-a'), weight: 3 }],
	ruleSets: [
		{ ...set('ads'), etag: 'x' },
		{ ...set('tg'), etag: 'y' },
	],
	rewrites: [{ pattern: 'nas.home', addresses: ['192.0.2.1'], ttl: 5 }],
	fakeIp: { enabled: false, ipv4Range: '198.18.0.0/15', ipv6Range: null, seed: 1 },
	ruleCacheDir: '/opt/var/r',
};
const foreign = withForeign as Model;

const freeze = <T>(x: T): T => {
	if (typeof x === 'object' && x !== null) {
		Object.values(x).forEach(freeze);
		Object.freeze(x);
	}
	return x;
};

afterEach(() => {
	vi.restoreAllMocks();
});

describe('shoes model: a draft', () => {
	// Мутация: putRule собирает правило из полей формы → красный.
	it('unknown keys and hidden fields survive every edit', () => {
		const base = freeze(structuredClone(foreign));
		const [r0, r1, r2] = foreign.rules;
		const start = draftOf(base);

		expect(moveRule(start, 0, 1).model).toEqual({ ...foreign, rules: [r1, r0, r2] });

		const edited = { ...base.rules[1], domainSuffixes: ['b.example'] };
		expect(putRule(start, 1, edited).model).toEqual({
			...foreign,
			rules: [r0, { ...r1, domainSuffixes: ['b.example'] }, r2],
		});

		expect(saveList(start, { ...base.ruleSets[0], updateInterval: '7d' }).model).toEqual({
			...foreign,
			ruleSets: [{ ...foreign.ruleSets[0], updateInterval: '7d' }, foreign.ruleSets[1]],
		});

		expect(removeList(start, 'ads').draft.model).toEqual({
			...foreign,
			rules: [r0, { ...r1, ruleSets: ['tg'] }],
			ruleSets: [foreign.ruleSets[1]],
		});
		expect(base).toEqual(foreign);
	});

	// Мутация: не двигать ruleKeys → красный.
	it('moveRule keeps ruleKeys with the rule', () => {
		const start = draftOf(foreign);
		expect(start.ruleKeys).toEqual([0, 1, 2]);
		const up = moveRule(start, 2, 1);
		expect([up.ruleKeys, up.model.rules]).toEqual([
			[0, 2, 1],
			[foreign.rules[0], foreign.rules[2], foreign.rules[1]],
		]);
		// Перетащенное через несколько строк остальные не переставляет.
		const far = moveRule(start, 0, 2);
		expect([far.ruleKeys, far.model.rules]).toEqual([
			[1, 2, 0],
			[foreign.rules[1], foreign.rules[2], foreign.rules[0]],
		]);
		expect(moveRule(start, 0, -1)).toBe(start);
		expect(moveRule(start, 2, 3)).toBe(start);
		expect(moveRule(start, 1, 1)).toBe(start);
	});

	it('a new rule has no number, a removed one takes its own away', () => {
		const added = putRule(draftOf(foreign), null, rule({ domainSuffixes: ['new.example'] }));
		expect([added.ruleKeys, added.model.rules[3].domainSuffixes]).toEqual([[0, 1, 2, null], ['new.example']]);
		const left = removeRule(added, 1);
		expect([left.ruleKeys, left.model.rules]).toEqual([
			[0, 2, null],
			[added.model.rules[0], added.model.rules[2], added.model.rules[3]],
		]);
	});

	// Мутация: сравнивать строки JSON → красный на порядке ключей.
	it('sameModel looks at the order of arrays, not of keys', () => {
		const turned = (x: object) => Object.fromEntries(Object.entries(x).reverse());
		const same = { ...turned(foreign), rules: foreign.rules.map(turned) } as unknown as Model;
		expect(sameModel(foreign, same)).toBe(true);
		expect(sameModel(foreign, { ...foreign, rules: [...foreign.rules].reverse() })).toBe(false);
		expect(sameModel(foreign, { ...foreign, fakeIp: { ...foreign.fakeIp, enabled: true } })).toBe(false);
		expect(sameModel(foreign, { ...foreign, rules: foreign.rules.slice(0, 2) })).toBe(false);
		// Стёртое название — `undefined`, в запрос оно не попадёт.
		const untitled = model({ ruleSets: [set('a')] });
		expect(sameModel(untitled, model({ ruleSets: [set('a', { title: undefined })] }))).toBe(true);
		expect(sameModel(untitled, model({ ruleSets: [set('a', { title: 'A' })] }))).toBe(false);
	});
});

describe('shoes model: fields of a rule', () => {
	// Мутация: не снимать '*.' → красный.
	it('parseSites strips scheme, path, wildcard and case; reports the bad line', () => {
		const text = [
			'https://YouTube.com/watch?v=1#t',
			'*.googlevideo.com, .ytimg.com',
			'',
			'http://host.example:8080/',
			'пример.рф',
			'youtube.com.',
			'my_host.example ru',
			'bad!name',
			'a..example',
			'192.0.2.1',
			'*',
		].join('\n');
		expect(parseSites(text)).toEqual({
			values: [
				'youtube.com',
				'googlevideo.com',
				'ytimg.com',
				'host.example',
				'xn--e1afmkfd.xn--p1ai',
				'my_host.example',
				'ru',
			],
			errors: [
				{ line: 8, text: 'bad!name' },
				{ line: 9, text: 'a..example' },
				{ line: 10, text: '192.0.2.1' },
				{ line: 11, text: '*' },
			],
		});
		expect(parseSites(`${'a'.repeat(63)}.example\r\n${'a'.repeat(64)}.example`)).toEqual({
			values: [`${'a'.repeat(63)}.example`],
			errors: [{ line: 2, text: `${'a'.repeat(64)}.example` }],
		});
	});

	// Мутация: пустить любое не-ASCII в URL → красный.
	it('parseSites takes letters of any language and no other signs', () => {
		const bad = ['—', '«кино.рф»', '•', '✅', 'юзер@пример.рф'];
		expect(parseSites(`youtube.com —\n${bad.slice(1).join('\n')}\nкино。рф\nयूट्यूब.भारत`)).toEqual({
			values: ['youtube.com', 'xn--h1adke.xn--p1ai', 'xn--c2b0ahb7gc9e.xn--h2brj9c'],
			errors: bad.map((text, i) => ({ line: i + 1, text })),
		});
	});

	// Мутация: не отбрасывать хвост или резать по любому '#' → красный.
	it('the rest of a line after # is a comment', () => {
		const text = '# Видео — всё!\r\nyoutube.com # основной, сайт\r\n\t#ещё\nhttps://host.example/#x other.example';
		expect(parseSites(text)).toEqual({ values: ['youtube.com', 'host.example', 'other.example'], errors: [] });
		expect(parseNets('# дом\n1.1.1.1 # DNS\n1.1.1.2#x')).toEqual({ values: ['1.1.1.1'], errors: [{ line: 3, text: '1.1.1.2#x' }] });
	});

	// Мутация: не смотреть на запись IPv4 в IPv6 → красный.
	it('parseNets refuses IPv4 written as IPv6, as the module does', () => {
		const mapped = ['::ffff:1.2.3.4', '::FFFF:102:304', '0:0:0:0:0:ffff:0:0/96'];
		expect(parseNets([...mapped, '::ffff:1', '64:ff9b::1.2.3.4'].join('\n'))).toEqual({
			values: ['::ffff:1', '64:ff9b::1.2.3.4'],
			errors: mapped.map((text, i) => ({ line: i + 1, text })),
		});
	});

	it('parseNets takes addresses and networks of both families; reports the bad line', () => {
		expect(parseNets('203.0.113.0/24\n1.1.1.1, 2001:db8::/32\n2001:db8::1\n1.2.3.4/33\n1.2.3\n1.2.3.4/\nexample.com\n2001:db8::/129')).toEqual({
			values: ['203.0.113.0/24', '1.1.1.1', '2001:db8::/32', '2001:db8::1'],
			errors: [
				{ line: 4, text: '1.2.3.4/33' },
				{ line: 5, text: '1.2.3' },
				{ line: 6, text: '1.2.3.4/' },
				{ line: 7, text: 'example.com' },
				{ line: 8, text: '2001:db8::/129' },
			],
		});
	});

	// Мутация: забыть одно из полей → красный.
	it('a rule is empty without sites, addresses, lists and sources', () => {
		expect([emptyRule(rule()), emptyRule(rule({ quic: true }))]).toEqual([true, true]);
		const one: Partial<Rule>[] = [
			{ sources: ['x'] },
			{ domains: ['x'] },
			{ domainSuffixes: ['x'] },
			{ ipCidrs: ['x'] },
			{ ruleSets: ['x'] },
		];
		expect(one.map((c) => emptyRule(rule(c)))).toEqual([false, false, false, false, false]);
	});
});

describe('shoes model: lists and groups', () => {
	// Мутация: оставить пустое правило → красный.
	it('removeList clears the tag from rules and removes the rule left empty, and only it', () => {
		const other = rule({ quic: true, target: 'block' });
		const start = draftOf(
			model({
				ruleSets: [set('ads'), set('tg')],
				rules: [
					other,
					rule({ ruleSets: ['ads'] }),
					rule({ ruleSets: ['ads'], domainSuffixes: ['a.example'] }),
					rule({ ruleSets: ['ads'], sources: ['192.168.1.5'] }),
					rule({ ruleSets: ['tg'] }),
				],
			}),
		);
		expect(listUsers(start.model, 'ads')).toEqual([1, 2, 3]);
		const { draft, removedRules } = removeList(start, 'ads');
		expect(removedRules).toEqual([1]);
		expect(draft).toEqual({
			model: model({
				ruleSets: [set('tg')],
				rules: [other, rule({ domainSuffixes: ['a.example'] }), rule({ sources: ['192.168.1.5'] }), rule({ ruleSets: ['tg'] })],
			}),
			ruleKeys: [0, 2, 3, 4],
		});
	});

	// Мутация: удалить и поставить direct → красный.
	it('removeGroup refuses while a rule or the fallback points to it', () => {
		const groups: Model['groups'] = [
			{ tag: 'a', kind: 'selector', members: members('t-a') },
			{ tag: 'b', kind: 'urlTest', members: members('t-a') },
			// Тег группы — не id туннеля.
			{ tag: 'c', kind: 'urlTest', members: members('t-a') },
		];
		const m = model({ groups, rules: [rule(), rule({ target: { group: 'a' } }), rule({ target: { tunnel: 'c' } })], fallback: { group: 'b' } });
		const d = draftOf(m);
		expect([groupUsers(m, 'a'), groupUsers(m, 'b'), groupUsers(m, 'c')]).toEqual([
			{ rules: [1], fallback: false },
			{ rules: [], fallback: true },
			{ rules: [], fallback: false },
		]);
		expect([removeGroup(d, 'a'), removeGroup(d, 'b')]).toEqual([null, null]);
		expect(removeGroup(d, 'c')).toEqual({ ...d, model: { ...m, groups: groups.slice(0, 2) } });
	});

	// Мутация: править только свой → красный.
	it('saveList aligns twins of one url and format, not of another format', () => {
		const url = 'https://e.example/same';
		const sets = [set('a', { url }), set('b', { url, title: 'B' }), set('c', { url, format: 'json' }), set('d')];
		const start = draftOf(model({ ruleSets: sets }));
		const saved = set('a', { url, updateInterval: '7d', via: 't-a', title: 'A' });
		expect(saveList(start, saved).model.ruleSets).toEqual([
			saved,
			{ ...sets[1], updateInterval: '7d', via: 't-a' },
			sets[2],
			sets[3],
		]);
		// Новый список — в конец.
		expect(saveList(start, set('e')).model.ruleSets).toEqual([...sets, set('e')]);
		const tags = (...of: [string, 'srs' | 'json' | null, string?]) => twinsOf(start.model, ...of).map((s) => s.tag);
		expect([tags(url, 'srs'), tags(url, 'srs', 'a')]).toEqual([['a', 'b'], ['b']]);
		expect(tags(url, null)).toEqual(['a', 'b', 'c']);
		expect([tags(url, 'json', 'c'), tags('https://e.example/none', 'srs')]).toEqual([[], []]);
	});

	// Мутация: не обрезать → красный.
	it('spaces around a pasted link are dropped', () => {
		const start = draftOf(model({ ruleSets: [set('a')] }));
		expect(twinsOf(start.model, ` ${set('a').url}\n`, 'srs')[0]?.tag).toBe('a');
		const pasted = set('b', { url: ` ${set('a').url} `, updateInterval: '7d' });
		expect(saveList(start, pasted).model.ruleSets).toEqual([
			set('a', { updateInterval: '7d' }),
			{ ...pasted, url: set('a').url },
		]);
	});

	// Правила тега — `new_tag` и `tag_ok` модуля. Мутации: номер по порядку; не смотреть на taken → красный.
	it('newTag repeats neither a removed tag nor a taken one', () => {
		const removed = newTag('group', []);
		expect(removed).toMatch(/^group-[a-z0-9]{1,7}$/);
		expect(newTag('group', [])).not.toBe(removed);

		const next = [5, 5, 4294967295];
		vi.spyOn(crypto, 'getRandomValues').mockImplementation((into) => {
			(into as Uint32Array)[0] = next.shift()!;
			return into;
		});
		expect([newTag('list', []), newTag('list', ['list-5'])]).toEqual(['list-5', 'list-1z141z3']);
	});
});

describe('shoes model: settings', () => {
	// Мутация: всегда "shoes-rules" → красный.
	it('setCache keeps a custom directory and restores it after off and on', () => {
		const dir = (d: Draft) => d.model.ruleCacheDir;
		const start = draftOf(foreign);
		const off = setCache(start, false, foreign);
		expect([dir(setCache(start, true, foreign)), dir(off), dir(setCache(off, true, foreign))]).toEqual([
			'/opt/var/r',
			null,
			'/opt/var/r',
		]);
		expect(dir(setCache(draftOf(model()), true, model()))).toBe('shoes-rules');
	});

	it('a DNS server is put, changed in its place and taken out', () => {
		const d = draftOf(model({ dnsServers: ['tls://a.example', 'tls://b.example', 'tls://d.example'] }));
		const servers = (next: Draft) => next.model.dnsServers;
		expect(servers(putDns(d, null, 'tls://c.example'))).toEqual(['tls://a.example', 'tls://b.example', 'tls://d.example', 'tls://c.example']);
		expect(servers(putDns(d, 1, 'tls://c.example'))).toEqual(['tls://a.example', 'tls://c.example', 'tls://d.example']);
		expect(servers(removeDns(d, 1))).toEqual(['tls://a.example', 'tls://d.example']);
	});
});

describe('shoes model: hints and places', () => {
	// Мутация: не смотреть на ruleCacheDir → красный.
	it('problems names a short interval only while copies are kept', () => {
		const intervals = ['5h', '359m', '6h', '21600s', '1d', null];
		const sets = intervals.map((updateInterval, i) => set(`l${i}`, { updateInterval }));
		expect(problems(model({ ruleSets: sets }))).toEqual([]);
		expect(problems(model({ ruleSets: sets, ruleCacheDir: 'x' }))).toEqual(
			[0, 1].map((index) => ({ place: { section: 'lists', index, field: 'updateInterval' }, kind: 'shortInterval' })),
		);
	});

	it('problems names what is not filled in', () => {
		expect(problems(foreign)).toEqual([]);
		const m = model({
			// «Весь QUIC» модуль принимает.
			rules: [rule({ quic: true, target: 'block' }), rule(), rule({ domains: ['a.example'], target: { tunnel: '' } })],
			groups: [{ tag: 'g', kind: 'fallback', members: [] }],
			ruleSets: [set('a', { url: ' ' })],
			fallback: { group: '' },
			dnsServers: [],
			fakeIp: { enabled: true, ipv4Range: '', ipv6Range: null },
		});
		expect(problems(m)).toEqual([
			{ place: { section: 'rules', index: 1 }, kind: 'emptyRule' },
			{ place: { section: 'rules', index: 2, field: 'target' }, kind: 'noTarget' },
			{ place: { section: 'rules', field: 'fallback' }, kind: 'noTarget' },
			{ place: { section: 'groups', index: 0, field: 'members' }, kind: 'noMembers' },
			{ place: { section: 'lists', index: 0, field: 'url' }, kind: 'noUrl' },
			{ place: { section: 'settings', field: 'dnsServers' }, kind: 'noDns' },
			{ place: { section: 'settings', field: 'fakeIp.ipv4Range' }, kind: 'noPool' },
		]);
		// Выключенные диапазоны модуль не читает.
		expect(problems(model({ fakeIp: { enabled: false, ipv4Range: '', ipv6Range: null } }))).toEqual([]);
	});

	it('problems names an encrypted DNS server given by an IPv6 address', () => {
		const kinds = (...dnsServers: string[]) => problems(model({ dnsServers })).map((p) => [p.place.field, p.kind]);
		for (const server of ['https://[2001:db8::1]/dns-query', 'tls://[2001:db8::1]:853', 'h3://[2001:db8::1]/dns-query']) {
			expect(kinds('https://1.1.1.1/dns-query', server), server).toEqual([['dnsServers', 'dnsIpv6']]);
		}
		expect(kinds('udp://[2001:db8::1]', 'tcp://[2001:db8::1]:53', 'https://dns.example/dns-query{?dns}', 'https://dns.example/[a]')).toEqual([]);
	});

	// Перечень — из теста модуля b42_refusals_name_the_field и таблицы B42. Мутация: забыть rewrites → красный.
	it('fieldPlace maps every field form of the module and falls back to model', () => {
		const places: Record<string, Place> = {
			'rules[1]': { section: 'rules', index: 1 },
			'rules[1].target': { section: 'rules', index: 1, field: 'target' },
			'rules[1].domains': { section: 'rules', index: 1, field: 'domains' },
			'rules[1].domainSuffixes': { section: 'rules', index: 1, field: 'domainSuffixes' },
			'rules[1].ipCidrs': { section: 'rules', index: 1, field: 'ipCidrs' },
			'rules[1].sources': { section: 'rules', index: 1, field: 'sources' },
			'rules[12].ruleSets': { section: 'rules', index: 12, field: 'ruleSets' },
			fallback: { section: 'rules', field: 'fallback' },
			'groups[1]': { section: 'groups', index: 1 },
			'groups[1].members': { section: 'groups', index: 1, field: 'members' },
			'groups[0].title': { section: 'groups', index: 0, field: 'title' },
			'groups[0].icon': { section: 'groups', index: 0, field: 'icon' },
			'ruleSets[1]': { section: 'lists', index: 1 },
			'ruleSets[1].title': { section: 'lists', index: 1, field: 'title' },
			'ruleSets[1].via': { section: 'lists', index: 1, field: 'via' },
			'ruleSets[1].updateInterval': { section: 'lists', index: 1, field: 'updateInterval' },
			dnsServers: { section: 'settings', field: 'dnsServers' },
			'fakeIp.ipv4Range': { section: 'settings', field: 'fakeIp.ipv4Range' },
			'fakeIp.ipv6Range': { section: 'settings', field: 'fakeIp.ipv6Range' },
			'rewrites[1]': { section: 'settings', index: 1, field: 'rewrites' },
			'rewrites[1].addresses': { section: 'settings', index: 1, field: 'rewrites.addresses' },
			ruleCacheDir: { section: 'settings', field: 'ruleCacheDir' },
		};
		for (const [field, place] of Object.entries(places)) expect(fieldPlace(field), field).toEqual(place);
		for (const field of [undefined, '', 'later', 'later[1].x', 'fakeIp']) expect(fieldPlace(field)).toEqual({ section: 'model' });
	});
});

describe('shoes model: own DNS answers', () => {
	const r = (pattern: string, ...addresses: string[]) => ({ pattern, addresses });
	const patterns = (d: Draft) => d.model.rewrites.map((x) => x.pattern);

	it('a name is what the component accepts', () => {
		const ok = { ' Nas.Home. ': 'nas.home', nas: 'nas', '*.Home': '*.home', 'node*.lan.home': 'node*.lan.home', 'дом.рф': 'xn--d1aqf.xn--p1ai' };
		for (const [text, pattern] of Object.entries(ok)) expect([text, parsePattern(text)]).toEqual([text, pattern]);
		for (const text of ['', '*', '*.', 'a b', '192.168.1.1', '*.*.home', 'a*b*.home', 'nas.ho*e', 'nas*', 'https://nas.home', 'до*м.рф']) {
			expect([text, parsePattern(text)]).toEqual([text, null]);
		}
	});

	it('addresses are addresses, not networks', () => {
		expect(parseAddresses('192.168.1.20\nfd00::1')).toEqual({ values: ['192.168.1.20', 'fd00::1'], errors: [] });
		expect(parseAddresses('192.168.1.0/24\nnas').errors.map((e) => e.line)).toEqual([1, 2]);
	});

	it('a name goes before a more general one, or its answer would never be given', () => {
		let d = draftOf(model({ rewrites: [r('a.home', '192.0.2.1'), r('*.home', '192.0.2.2')] }));
		d = putRewrite(d, null, r('nas.home', '192.0.2.3'));
		d = putRewrite(d, null, r('*.lan.home', '192.0.2.4'));
		d = putRewrite(d, null, r('*.net', '192.0.2.5'));
		expect(patterns(d)).toEqual(['a.home', 'nas.home', '*.lan.home', '*.home', '*.net']);
		// Адреса правятся на месте, новое имя — на своё место.
		expect(patterns(putRewrite(d, 3, r('*.home', '::1')))).toEqual(patterns(d));
		expect(patterns(putRewrite(d, 3, r('b.home', '::1')))).toEqual(['a.home', 'nas.home', '*.lan.home', '*.net', 'b.home']);
		expect(patterns(removeRewrite(d, 1))).toEqual(['a.home', '*.lan.home', '*.home', '*.net']);
	});

	it('a new name does not take the answers of the ones that are there', () => {
		const put = (there: string[], name: string) =>
			patterns(putRewrite(draftOf(model({ rewrites: there.map((p) => r(p, '192.0.2.1')) })), null, r(name, '192.0.2.2')));
		// Короче, но о другом: места не меняет.
		expect(put(['*.net', '*.lan.home'], '*.home')).toEqual(['*.net', '*.lan.home', '*.home']);
		expect(put(['*.net', 'nas.home'], 'n*.home')).toEqual(['*.net', 'nas.home', 'n*.home']);
		expect(put(['a*.home'], 'bx*.home')).toEqual(['a*.home', 'bx*.home']);
		expect(put(['*b.home'], '*xc.home')).toEqual(['*b.home', '*xc.home']);
		expect(put(['*.a.home', 'b*.home'], '*.b.home')).toEqual(['*.a.home', '*.b.home', 'b*.home']);
		expect(put(['a*.home', '*b.home'], 'ax*.home')).toEqual(['ax*.home', 'a*.home', '*b.home']);
		expect(put(['a*.home', 'a.b.home'], 'a*c.home')).toEqual(['a*c.home', 'a*.home', 'a.b.home']);
		// Свой адрес `*.x` даёт и самому `x`.
		expect(put(['*.lan.home'], 'lan.home')).toEqual(['lan.home', '*.lan.home']);
		// Закрытое новым остаётся перед ним.
		expect(put(['a*.home', 'cb.home'], '*b.home')).toEqual(['cb.home', '*b.home', 'a*.home']);
	});
});

describe('parseEntries', () => {
	it('sorts a mixed paste into sites and nets, names the rest by line', () => {
		expect(parseEntries('https://A.example/x, 192.0.2.0/24 # свой\n10.0.0.1\nно$т a.example 1.2.3.4/99')).toEqual({
			sites: ['a.example'],
			nets: ['192.0.2.0/24', '10.0.0.1'],
			errors: [
				{ line: 3, text: 'но$т' },
				{ line: 3, text: '1.2.3.4/99' },
			],
		});
	});

	it('keeps what the rule already holds, though the page would not accept it', () => {
		expect(parseEntries('.Odd.example\nbad$net', { sites: ['.Odd.example'], nets: ['bad$net'] })).toEqual({
			sites: ['.Odd.example'],
			nets: ['bad$net'],
			errors: [],
		});
	});
});
