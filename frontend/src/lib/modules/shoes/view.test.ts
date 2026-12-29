// @vitest-environment node
import { describe, expect, it } from 'vitest';
import type { CoreTunnel, Group, Nodes, ShoesState, Unrouted } from './api';
import { members, model, rule, shoesState, STATE_LIST_FAILED } from './fixtures.test-helper';
import { draftOf, moveRule, putRule, removeRule, saveList, type Draft } from './model';
import { delayTargets, groupNow, listStatus, mode, passable, ruleRow, tunnelIds, tunnelUse, warnings } from './view';

const FREE = { held: false, holder: null, lock: null, error: null };
const HELD = { held: true, holder: 'shoes', lock: null, error: null };
const ERROR = { code: 'shoes.exited', message: 'm', ruleList: null };

const tunnel = (id: string, name: string, state: CoreTunnel['state'] = 'running'): CoreTunnel => ({ id, name, state, enabled: true });

const list = (tag: string, url = `https://e.example/${tag}`, title?: string) => ({
	tag,
	url,
	format: 'srs' as const,
	updateInterval: null,
	via: null,
	...(title ? { title } : {}),
});

describe('shoes view: mode', () => {
	const engine = (status: ShoesState['engine']['status']) => ({ status, version: null, build: null, reason: null });
	const off = { running: false, ready: false };

	// Мутация: failed при любом lastError → красный на «работает с замечанием».
	it.each<[string, Partial<ShoesState>, string]>([
		['the engine is absent', { engine: engine('absent'), right: FREE, ...off }, 'noEngine'],
		['the engine does not fit, whoever holds', { engine: engine('unsupported'), right: { ...FREE, holder: 'firc' }, ...off }, 'noEngine'],
		['another one holds the right', { right: { ...FREE, holder: 'firc' }, ...off }, 'busy'],
		['FIRC runs, the right is free', { right: { ...FREE, lock: 'FIRC' }, ...off }, 'busy'],
		['the right is ours, FIRC has its lock', { right: { ...HELD, lock: 'FIRC' }, ...off, lastError: ERROR }, 'busy'],
		['nobody holds', { right: FREE, ...off }, 'off'],
		['nobody holds, the last enable failed', { right: FREE, ...off, lastError: ERROR }, 'off'],
		['answers', { right: HELD, running: true, ready: true }, 'on'],
		['answers, with an error beside', { right: HELD, running: true, ready: true, lastError: ERROR }, 'on'],
		['runs and has not answered', { right: HELD, running: true, ready: false }, 'starting'],
		['runs, has not answered, an error is known', { right: HELD, running: true, ready: false, lastError: { ...ERROR, code: 'shoes.rule_list' } }, 'failed'],
		['fell and is started again', { right: HELD, running: true, ready: false, lastError: ERROR }, 'starting'],
		['fell and stays down', { right: HELD, ...off, lastError: ERROR }, 'failed'],
		['does not run, no reason', { right: HELD, ...off, starting: false }, 'failed'],
		['is being started, no process yet', { right: HELD, ...off, starting: true }, 'starting'],
		['is being started, the right is still nobody\'s', { right: FREE, ...off, starting: true }, 'off'],
	])('%s', (_, changes, expected) => {
		expect(mode(shoesState(changes))).toBe(expected);
	});
});

describe('shoes view: tunnels', () => {
	const s = shoesState({ unavailableTunnels: ['t-nolink', 't-gone', 't-new', 't-off'] });
	const tunnels = [
		tunnel('t-up', 'Up'),
		tunnel('t-ext', 'Ext', 'external'),
		tunnel('t-nolink', 'NoLink'),
		tunnel('t-down', 'Down', 'stopped'),
		tunnel('t-off', 'Off', 'stopped'),
		tunnel('t-err', 'Err', 'error'),
		tunnel('t-wait', 'Wait', 'starting'),
		tunnel('t-new', 'New', 'starting'),
	];

	// Ядро судит по рукопожатию, а у простаивающего туннеля его давно не было.
	it('a tunnel the engine got through works, whatever the handshake says', () => {
		const of = (delayMs: number | null) => ({ tunnels: tunnels.map(({ id, name }) => ({ id, name, delayMs })), proxies: [], groups: [] });
		const changed = (nodes: Nodes | null, state = s, checking: string[] = []) =>
			passable(tunnels, state, nodes, checking)!.filter((t, i) => t.state !== tunnels[i].state).map((t) => [t.id, t.state]);
		// Без связи (`t-new`) задержка — о прошлом, у остановленного и сломанного — тоже.
		expect(changed(of(42))).toEqual([['t-wait', 'running']]);
		expect([changed(of(null)), changed(null), changed(of(42), { ...s, ready: false })]).toEqual([[], [], []]);
		// Новая проверка ещё идёт — прежняя задержка не довод.
		expect(changed(of(42), s, ['t-wait'])).toEqual([]);
		expect(passable(null, s, of(42), [])).toBeNull();
	});

	// Мутации: смотреть только unavailableTunnels → красный на t-down и t-err; он прежде состояния → красный на t-new.
	it('tunnelUse is the state the core gives, link or not; deleted without a core record', () => {
		const use = (id: string) => tunnelUse(id, s, tunnels);
		const ids = ['t-up', 't-ext', 't-nolink', 't-down', 't-off', 't-err', 't-wait', 't-new', 't-gone', 't-other'];
		expect(Object.fromEntries(ids.map((id) => [id, use(id)]))).toEqual({
			't-up': 'ok',
			't-ext': 'ok',
			// Уже поднялся, движок ещё не подхватил.
			't-nolink': 'starting',
			't-down': 'stopped',
			't-off': 'stopped',
			't-err': 'failed',
			't-wait': 'starting',
			't-new': 'starting',
			't-gone': 'deleted',
			't-other': 'deleted',
		});
	});

	it('tunnelUse without the tunnels of the core says only what the state knows', () => {
		expect([tunnelUse('t-nolink', s, null), tunnelUse('t-up', s, null), tunnelUse('t-up', null, null)]).toEqual([
			'failed',
			'unknown',
			'unknown',
		]);
		expect(tunnelUse('t-down', null, tunnels)).toBe('stopped');
	});

	it('delayTargets skips members of self-checking groups and keeps members of manual ones', () => {
		const m = model({
			rules: [
				rule({ target: { tunnel: 't-rule' } }),
				rule({ target: { tunnel: 't-fast' } }),
				rule({ target: { group: 'g' } }),
				rule({ target: 'block' }),
			],
			groups: [
				{ tag: 'g', kind: 'selector', members: members('t-hand', 't-spare', 't-rule') },
				{ tag: 'h', kind: 'urlTest', members: members('t-fast') },
				{ tag: 'i', kind: 'fallback', members: members('t-spare') },
			],
			ruleSets: [{ ...list('a'), via: 't-via' }, list('b')],
			fallback: { tunnel: 't-rest' },
		});
		expect(delayTargets(m)).toEqual(['t-rule', 't-rest', 't-hand', 't-via']);
	});
});

describe('shoes view: groups', () => {
	const manual: Group = { tag: 'tv', kind: 'selector', members: members('t-a', 't-b') };
	const fast: Group = { tag: 'fast', kind: 'urlTest', members: members('t-a', 't-b') };
	const nodes: Nodes = {
		tunnels: [],
		proxies: [], groups: [
			{ tag: 'tv', kind: 'selector', now: 't-a', members: ['t-a', 't-b'] },
			{ tag: 'fast', kind: 'urlTest', now: 't-b', members: ['t-a', 't-b'] },
		],
	};

	// Мутация: первый участник вместо choices → красный.
	it('groupNow shows the saved choice of a manual group while the engine is off, and nothing for the others', () => {
		const off = shoesState({ ready: false, choices: { tv: { tunnel: 't-b' } } });
		// Прежний ответ движка остался у страницы: он не в счёт.
		for (const n of [null, nodes]) {
			expect(groupNow(manual, off, n)).toEqual({ tunnel: 't-b', live: false });
			expect(groupNow(fast, off, n)).toEqual({ tunnel: null, live: false });
		}
		expect(groupNow(manual, null, null)).toEqual({ tunnel: null, live: false });
	});

	// Мутации: прокси как туннель в `tunnelUse` или в `groupTunnels` → красный.
	it('a proxy is shown by its name, is deleted when the list lacks it and is not measured as a tunnel', () => {
		const mixed: Group = { ...manual, members: [{ proxy: 'p1' }, ...members('t-a')] };
		const m = model({ groups: [mixed], rules: [rule({ target: { proxy: 'p1' } }), rule({ target: { proxy: '' } })] });
		const off = shoesState({ ready: false, choices: { tv: { proxy: 'p1' } } });
		const shown = { kind: 'tunnel', name: 'Прокси', use: 'deleted', delayMs: null };
		expect(m.rules.map((r) => ruleRow(r, m, off, null, []).target)).toMatchObject([shown, { kind: 'none' }]);
		expect(ruleRow(rule({ target: { group: 'tv' } }), m, off, null, []).target).toMatchObject({ now: shown });
		expect([tunnelIds(m, null, []), delayTargets(m)]).toEqual([['t-a'], ['t-a']]);
	});

	it('groupNow follows the engine while it answers', () => {
		const on = shoesState({ choices: { tv: { tunnel: 't-b' } } });
		expect([groupNow(manual, on, nodes), groupNow(fast, on, nodes)]).toEqual([
			{ tunnel: 't-a', live: true },
			{ tunnel: 't-b', live: true },
		]);
		// Новой группы движок ещё не знает.
		expect(groupNow({ ...fast, tag: 'new' }, on, nodes)).toEqual({ tunnel: null, live: false });
	});
});

describe('shoes view: rules', () => {
	const m = model({
		groups: [{ tag: 'group-1', title: 'Fastest', icon: 'zap', kind: 'urlTest', members: members('t-a') }],
		ruleSets: [list('list-1', undefined, 'Telegram'), list('ads')],
	});
	const nodes: Nodes = {
		tunnels: [{ id: 't-a', name: 'A', delayMs: 42 }],
		proxies: [], groups: [{ tag: 'group-1', kind: 'urlTest', now: 't-a', members: ['t-a'] }],
	};
	const tunnels = [tunnel('t-a', 'Helsinki'), tunnel('t-b', 'Frankfurt', 'stopped')];
	const row = (changes: Parameters<typeof rule>[0]) => ruleRow(rule(changes), m, shoesState(), nodes, tunnels);
	const what = (changes: Parameters<typeof rule>[0]) => {
		const { whatKind, what, count, others, marks } = row(changes);
		return [whatKind, what, count, others, marks];
	};

	// Мутация: в `count` только показанные → красный.
	it('ruleRow names three of the first kind and counts all of it and the rest', () => {
		expect(what({ domains: ['exact.a'], domainSuffixes: ['b', 'c', 'd'] })).toEqual(['sites', ['b', 'c', 'd'], 4, 0, []]);
		expect(what({ domains: ['exact.a'] })).toEqual(['sites', ['exact.a'], 1, 0, []]);
		expect(what({ ruleSets: ['list-1'] })).toEqual(['lists', ['Telegram'], 1, 0, []]);
		expect(what({ ruleSets: ['list-1', 'ads', 'gone', 'more'] })).toEqual(['lists', ['Telegram', 'ads', 'gone'], 4, 0, []]);
		expect(what({ ipCidrs: ['1.1.1.1', '2.2.2.2'] })).toEqual(['nets', ['1.1.1.1', '2.2.2.2'], 2, 0, []]);
		expect(what({ domainSuffixes: ['b'], ruleSets: ['ads'], ipCidrs: ['1.1.1.1'] })).toEqual(['lists', ['ads'], 1, 2, []]);
		expect(what({ domainSuffixes: ['b'], ipCidrs: ['1.1.1.1'] })).toEqual(['sites', ['b'], 1, 1, []]);
		expect(what({ quic: true, sources: ['192.168.1.5'] })).toEqual(['none', [], 0, 0, ['quic', 'sources']]);
	});

	it('ruleRow says where the rule sends and through what', () => {
		const helsinki = { kind: 'tunnel', id: 't-a', name: 'Helsinki', use: 'ok', delayMs: 42 };
		expect(row({ target: 'block' }).target).toEqual({ kind: 'block' });
		expect(row({ target: { tunnel: '' } }).target).toEqual({ kind: 'none' });
		expect(row({ target: { tunnel: 't-b' } }).target).toEqual({
			kind: 'tunnel',
			id: 't-b',
			name: 'Frankfurt',
			use: 'stopped',
			delayMs: null,
		});
		expect(row({ target: { group: 'group-1' } }).target).toEqual({
			kind: 'group',
			tag: 'group-1',
			title: 'Fastest',
			icon: 'zap',
			now: helsinki,
			live: true,
		});
		// Движок не отвечает: задержка и туннель группы — от прежнего ответа, их нет. Туннели ядра не получены — id.
		const off = ruleRow(rule({ target: { tunnel: 't-a' } }), m, shoesState({ ready: false }), nodes, null);
		expect(off.target).toEqual({ kind: 'tunnel', id: 't-a', name: 't-a', use: 'unknown', delayMs: null });
	});
});

describe('shoes view: lists', () => {
	// Мутация: сравнивать тег → красный.
	it('listStatus marks every list that shares the failed url', () => {
		const url = 'https://lists.example/a.srs?t=secret';
		const m = model({
			ruleSets: [list('zz', url), list('ads', url), list('other', 'https://lists.example/a.srs?t=another')],
			rules: [rule({ ruleSets: ['zz', 'other'], target: 'block' })],
		});
		const s = JSON.parse(STATE_LIST_FAILED) as ShoesState;
		expect(m.ruleSets.map((x) => listStatus(x, m, draftOf(m), s))).toEqual(['failed', 'failed', 'unknown']);
		// Другая ошибка о списках не говорит.
		expect(listStatus(m.ruleSets[1], m, draftOf(m), { ...s, lastError: ERROR })).toBe('unused');
	});

	// Мутации: адрес отказа из черновика; использование из base; «Скачан» без сверки адреса → красный.
	it('listStatus says nothing of a link changed in the draft', () => {
		const base = model({
			ruleSets: [list('ads', 'https://lists.example/a.srs?t=secret'), list('twin', 'https://lists.example/a.srs?t=secret'), list('tg')],
			rules: [rule({ ruleSets: ['ads', 'tg'] })],
		});
		const s = {
			...(JSON.parse(STATE_LIST_FAILED) as ShoesState),
			ruleLists: [{ tag: 'tg', ranges: 1, unrouted: 0, omitted: 0, routes: 1, overLimit: false }],
		};
		const statuses = (d: Draft) => d.model.ruleSets.map((x) => listStatus(x, base, d, s));
		expect(statuses(draftOf(base))).toEqual(['failed', 'failed', 'loaded']);
		const relinked = (d: Draft, i: number) => saveList(d, { ...base.ruleSets[i], url: 'https://e.example/new' });
		expect(statuses(relinked(draftOf(base), 0))).toEqual(['unknown', 'failed', 'loaded']);
		expect(statuses(relinked(draftOf(base), 2))).toEqual(['failed', 'failed', 'unknown']);
		expect(statuses(removeRule(relinked(draftOf(base), 2), 0))).toEqual(['failed', 'failed', 'unused']);
	});

	it('listStatus tells loaded, unused and unknown', () => {
		const m = model({ ruleSets: [list('a'), list('b'), list('c')], rules: [rule({ ruleSets: ['a', 'c'] })] });
		const s = shoesState({ ruleLists: [{ tag: 'a', ranges: 1, unrouted: 0, omitted: 0, routes: 1, overLimit: false }] });
		expect(m.ruleSets.map((x) => listStatus(x, m, draftOf(m), s))).toEqual(['loaded', 'unused', 'unknown']);
		expect(m.ruleSets.map((x) => listStatus(x, m, draftOf(m), null))).toEqual(['unknown', 'unused', 'unknown']);
	});
});

describe('shoes view: warnings', () => {
	const u = (at: number, by: number | null = null): Unrouted => ({
		rule: at,
		ruleSet: null,
		ranges: ['1.0.0.0/8'],
		count: 1,
		code: by === null ? 'private' : 'directOverlap',
		by,
		reason: 'r',
	});
	const base = model({ rules: [rule({ ipCidrs: ['1.1.1.1'] }), rule({ ipCidrs: ['1.0.0.0/8'], target: 'block' })] });

	// Мутация: индекс черновика вместо ruleKeys → красный.
	it('warnings follow the rule after a move in the draft', () => {
		const s = shoesState({ unrouted: [u(1), u(1, 0)] });
		expect(warnings(s, draftOf(base)).unroutedByRow).toEqual(new Map([[1, [u(1), u(1, 0)]]]));

		const moved = moveRule(draftOf(base), 1, 0);
		expect(warnings(s, moved).unroutedByRow).toEqual(
			new Map([[0, [{ ...u(1), rule: 0 }, { ...u(1, 0), rule: 0, by: 1 }]]]),
		);

		// Новое правило встало на место прежнего номера 1: отметок у него нет.
		const replaced = putRule(removeRule(draftOf(base), 1), null, rule({ domains: ['new.example'] }));
		expect(warnings(s, replaced)).toMatchObject({ unroutedByRow: new Map(), unroutedGone: 1 });

		// Убрано правило, на которое отметка ссылалась.
		expect(warnings(s, removeRule(draftOf(base), 0)).unroutedByRow.get(0)?.map((x) => x.by)).toEqual([null, null]);
	});

	it('warnings pass on the lists over the limit and the blocked addresses', () => {
		const s = shoesState({ listsOverLimit: [{ tag: 'ads', routes: 2001 }], blocked: ['1.0.0.0/8'] });
		expect(warnings(s, draftOf(base))).toEqual({
			overLimit: [{ tag: 'ads', routes: 2001 }],
			unroutedByRow: new Map(),
			unroutedGone: 0,
			blocked: ['1.0.0.0/8'],
		});
	});
});
