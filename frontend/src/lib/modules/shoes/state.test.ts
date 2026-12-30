// Стор экрана маршрутизации: события — настоящим `invalidateResource`, запросы — подменой.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/core';
import { invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';
import type { CoreTunnel, Model, Nodes, ShoesState } from './api';
import { members, model, rule, shoesState, proxy } from './fixtures.test-helper';
import { moveRule, putRule } from './model';
import { ShoesPage } from './state.svelte';
import { deferred, type Deferred } from '$lib/test-utils/deferred';
import { event } from '$lib/test-utils/coreStream';

const h = vi.hoisted(() => ({
	getState: vi.fn(),
	getModel: vi.fn(),
	putModel: vi.fn(),
	getNodes: vi.fn(),
	listTunnels: vi.fn(),
	enable: vi.fn(),
	disable: vi.fn(),
	select: vi.fn(),
	testDelay: vi.fn(),
}));
vi.mock('./api', async (orig) => ({ ...(await orig<typeof import('./api')>()), ...h }));
const listProxies = vi.hoisted(() => vi.fn());
vi.mock('./proxy/api', async (orig) => ({ ...(await orig<typeof import('./proxy/api')>()), listProxies }));

const OFF = shoesState({ running: false, ready: false, right: { held: false, holder: null, lock: null, error: null } });
const ON = shoesState();
const NODES: Nodes = { tunnels: [], proxies: [], groups: [] };
const TUNNELS: CoreTunnel[] = [{ id: 't-1', name: 'Хельсинки', enabled: true, state: 'running' }];
const down = (state: string) => new ApiError('module_unavailable', 'm', 503, { state });

const A = model({ rules: [rule({ domainSuffixes: ['a.example'] }), rule({ domainSuffixes: ['b.example'] })] });
const B = model({ rules: [rule({ domainSuffixes: ['foreign.example'] })] });

let page: ShoesPage;
let stop: () => void;

const flush = () => vi.advanceTimersByTimeAsync(0);
async function open(state: ShoesState = OFF, saved: Model = A) {
	h.getState.mockResolvedValue(state);
	h.getModel.mockResolvedValue(saved);
	stop = page.start();
	await flush();
}
const sites = () => page.draft!.model.rules.map((r) => r.domainSuffixes[0]);

beforeEach(() => {
	vi.useFakeTimers();
	for (const fn of Object.values(h)) fn.mockReset();
	h.getNodes.mockResolvedValue(NODES);
	h.listTunnels.mockResolvedValue(TUNNELS);
	listProxies.mockReset().mockResolvedValue([]);
	h.putModel.mockResolvedValue(undefined);
	h.testDelay.mockResolvedValue({ outcome: 'ok', delayMs: 1 });
	page = new ShoesPage();
	stop = () => {};
});
afterEach(() => {
	// Иначе правки достанутся следующему тесту.
	page.cancel();
	stop();
	vi.useRealTimers();
});

describe('shoes page: the draft', () => {
	it('a clean draft follows the server model; a dirty one is kept and raises conflict', async () => {
		await open();
		h.getModel.mockResolvedValue(B);
		await event('shoes.model');
		expect([sites(), page.dirty, page.conflict]).toEqual([['foreign.example'], false, false]);

		h.getModel.mockResolvedValue(A);
		await event('shoes.model');
		page.edit(moveRule(page.draft!, 0, 1));
		h.getModel.mockResolvedValue(B);
		await event('shoes.model');
		expect([sites(), page.dirty, page.conflict]).toEqual([['b.example', 'a.example'], true, true]);

		// Вернули как было — спорить не о чем.
		h.getModel.mockResolvedValue(A);
		await event('shoes.model');
		expect([page.dirty, page.conflict]).toEqual([true, false]);

		h.getModel.mockResolvedValue(B);
		await event('shoes.model');
		page.cancel();
		expect([sites(), page.dirty, page.conflict]).toEqual([['foreign.example'], false, false]);
	});

	it('the same change made elsewhere is not a conflict', async () => {
		await open();
		page.edit(moveRule(page.draft!, 0, 1));
		h.getModel.mockResolvedValue({ ...A, rules: [A.rules[1], A.rules[0]] });
		await event('shoes.model');
		expect([page.dirty, page.conflict, page.draft!.ruleKeys]).toEqual([false, false, [0, 1]]);
	});

	it('cancel drops the edits', async () => {
		await open();
		page.edit(moveRule(page.draft!, 0, 1));
		page.cancel();
		expect([sites(), page.dirty]).toEqual([['a.example', 'b.example'], false]);
	});

	it('undoing the edit by hand shows what is on the server by then', async () => {
		await open();
		page.edit(moveRule(page.draft!, 0, 1));
		h.getModel.mockResolvedValue(B);
		await event('shoes.model');
		expect([sites(), page.conflict]).toEqual([['b.example', 'a.example'], true]);
		page.edit(moveRule(page.draft!, 0, 1));
		expect([sites(), page.dirty, page.conflict]).toEqual([['foreign.example'], false, false]);
	});

	it('while a window is open a foreign model does not replace the one it edits', async () => {
		await open();
		page.hold(true);
		h.getModel.mockResolvedValue(B);
		await event('shoes.model');
		expect([sites(), page.conflict]).toEqual([['a.example', 'b.example'], false]);
		// Окно закрыли без правок — на экране то, что на сервере.
		page.hold(false);
		expect(sites()).toEqual(['foreign.example']);

		h.getModel.mockResolvedValue(A);
		await event('shoes.model');
		page.hold(true);
		h.getModel.mockResolvedValue(B);
		await event('shoes.model');
		// Правка, ничего не менявшая, модель под окном тоже не подменяет.
		page.edit({ ...page.draft! });
		expect(sites()).toEqual(['a.example', 'b.example']);
		page.edit(putRule(page.draft!, 1, rule({ domainSuffixes: ['mine.example'] })));
		page.hold(false);
		expect([sites(), page.conflict]).toEqual([['a.example', 'mine.example'], true]);
	});

	it('a rule opened before the first model does not keep it out', async () => {
		page.hold(true);
		await open();
		expect(sites()).toEqual(['a.example', 'b.example']);
	});

	it('the same model read again keeps its objects, so the rows are not made anew', async () => {
		await open();
		const [first] = page.draft!.model.rules;
		h.getModel.mockResolvedValue(structuredClone(A));
		await event('shoes.model');
		expect(page.draft!.model.rules[0]).toBe(first);
	});

	it('edits outlive the page when the session ends, and are dropped when the user leaves', async () => {
		await open();
		page.edit(moveRule(page.draft!, 0, 1));
		stop();
		page = new ShoesPage();
		await open();
		expect([sites(), page.dirty, page.conflict]).toEqual([['b.example', 'a.example'], true, false]);

		// Пока был вход, модель сменили.
		stop();
		page = new ShoesPage();
		await open(OFF, B);
		expect([sites(), page.dirty, page.conflict]).toEqual([['b.example', 'a.example'], true, true]);

		page.cancel();
		stop();
		page = new ShoesPage();
		await open();
		expect([sites(), page.dirty]).toEqual([['a.example', 'b.example'], false]);
	});

	it('kept edits can be dropped before the model is read', async () => {
		await open();
		page.edit(moveRule(page.draft!, 0, 1));
		stop();
		page = new ShoesPage();
		h.getModel.mockRejectedValue(new TypeError('Failed to fetch'));
		stop = page.start();
		await flush();
		expect(page.dirty).toBe(true);
		page.cancel();
		expect([sites(), page.dirty]).toEqual([['a.example', 'b.example'], false]);
	});
});

describe('shoes page: saving', () => {
	it('save reads the model first and does not PUT over a foreign change', async () => {
		await open();
		page.edit(moveRule(page.draft!, 0, 1));
		const mine = page.draft!.model;
		h.getModel.mockResolvedValue(B);
		await page.save();
		expect(h.putModel).not.toHaveBeenCalled();
		expect([page.conflict, page.saving, page.saveError, sites()]).toEqual([true, false, null, ['b.example', 'a.example']]);

		h.putModel.mockImplementation(() => {
			h.getModel.mockResolvedValue(mine);
			return Promise.resolve();
		});
		await page.save(true);
		expect(h.putModel.mock.calls).toEqual([[mine]]);
		expect([page.dirty, page.conflict]).toEqual([false, false]);
	});

	it('the echo of the own save is not a conflict', async () => {
		const named = { ...A, groups: [{ tag: 'g', title: 'Дом', kind: 'selector' as const, members: members('t-1') }] };
		await open();
		page.edit({ ...page.draft!, model: { ...named, groups: [{ ...named.groups[0], title: ' Дом ' }] } });
		// Модуль обрезал название: прочитанное не равно отправленному.
		const reread = deferred<Model>();
		h.putModel.mockImplementation(() => {
			h.getModel.mockReturnValue(reread.promise);
			return Promise.resolve();
		});
		const saved = page.save();
		await event('shoes.model');
		// Ответа ещё нет: правка сейчас считалась бы от неприбранного.
		expect(page.saving).toBe(true);
		reread.resolve(named);
		await saved;
		expect([page.dirty, page.conflict, page.saving, page.saveError]).toEqual([false, false, false, null]);
		expect(page.draft!.model.groups[0].title).toBe('Дом');

		await event('shoes.model');
		expect([page.dirty, page.conflict]).toEqual([false, false]);
	});

	it('a failed save keeps the draft', async () => {
		await open();
		page.edit(moveRule(page.draft!, 0, 1));
		const refused = new ApiError('shoes.invalid_model', 'm', 400, { field: 'rules[0]' });
		h.putModel.mockRejectedValue(refused);
		await page.save();
		expect([sites(), page.dirty, page.conflict, page.saving]).toEqual([['b.example', 'a.example'], true, false, false]);
		expect(page.saveError).toBe(refused);

		// Место в отказе — строка черновика: после правки оно уже не то.
		page.edit(moveRule(page.draft!, 0, 1));
		expect(page.saveError).toBeNull();
	});

	it('a save whose answer was lost is recognised by the model', async () => {
		await open();
		page.edit(moveRule(page.draft!, 0, 1));
		const mine = page.draft!.model;
		h.putModel.mockImplementation(() => {
			h.getModel.mockResolvedValue(mine);
			return Promise.reject(new TypeError('Failed to fetch'));
		});
		await page.save();
		expect([page.dirty, page.saveError, sites()]).toEqual([false, null, ['b.example', 'a.example']]);
	});

	it('nothing is written when the model cannot be read', async () => {
		await open();
		page.edit(moveRule(page.draft!, 0, 1));
		h.getModel.mockRejectedValue(new TypeError('Failed to fetch'));
		await page.save();
		expect(h.putModel).not.toHaveBeenCalled();
		expect([page.dirty, page.saveError]).toEqual([true, expect.any(TypeError)]);
	});

	it('an edit during the save is not taken', async () => {
		await open();
		page.edit(moveRule(page.draft!, 0, 1));
		const put = deferred<void>();
		h.putModel.mockReturnValue(put.promise);
		const saved = page.save();
		await flush();
		page.edit(putRule(page.draft!, null, rule({ quic: true })));
		expect(page.draft!.model.rules).toHaveLength(2);
		put.resolve();
		await saved;
	});
});

describe('shoes page: reading', () => {
	it('a stale state answer is dropped', async () => {
		const first = deferred<ShoesState>();
		h.getState.mockReturnValueOnce(first.promise);
		h.getModel.mockResolvedValue(A);
		stop = page.start();
		h.getState.mockResolvedValue(ON);
		await event('shoes.state');
		first.resolve(OFF);
		await flush();
		expect(page.state).toBe(ON);
	});

	it('modules invalidation rereads state', async () => {
		await open();
		const taken = { ...OFF, right: { ...OFF.right, holder: 'ibbur' } };
		h.getState.mockResolvedValue(taken);
		await event('modules');
		expect(page.state).toBe(taken);
	});

	it('tunnels are reread by their own event, and a failure keeps the previous answer', async () => {
		await open();
		h.listTunnels.mockRejectedValue(new TypeError('x'));
		await event('tunnels');
		expect([page.tunnels, page.tunnelsError]).toEqual([TUNNELS, expect.any(TypeError)]);
		h.listTunnels.mockResolvedValue([]);
		await event('tunnels');
		expect([page.tunnels, page.tunnelsError]).toEqual([[], null]);
	});

	// Мутации: свежий список по событию; открытие страницы, правила или окна — без него; заново на каждое `hold`.
	it('asks for a fresh list of connections for a person, not for events', async () => {
		await open();
		expect(h.listTunnels.mock.calls).toEqual([[true]]);
		h.listTunnels.mockClear();
		await event('shoes.ifaces');
		await event('tunnels');
		document.dispatchEvent(new Event('visibilitychange'));
		await flush();
		expect(h.listTunnels.mock.calls).toEqual([[false], [false], [false]]);
		h.listTunnels.mockClear();
		page.hold(true);
		await flush();
		page.hold(true);
		await flush();
		expect(h.listTunnels.mock.calls).toEqual([[true]]);
		h.listTunnels.mockClear();
		page.hold(false);
		page.hold(true);
		await flush();
		expect(h.listTunnels.mock.calls).toEqual([[true]]);
	});

	it('nodes are read only from an answering engine and dropped when it refuses', async () => {
		await open();
		expect(h.getNodes).not.toHaveBeenCalled();
		h.getState.mockResolvedValue(ON);
		await event('shoes.state');
		expect(page.nodes).toBe(NODES);
		h.getNodes.mockRejectedValue(new ApiError('shoes.not_running', 'm', 409));
		h.getState.mockResolvedValue({ ...ON, applied: ON.applied + 1 });
		await event('shoes.state');
		expect(page.nodes).toBeNull();
		// Ответа о них так и нет — следующее состояние спрашивает снова.
		h.getNodes.mockResolvedValue(NODES);
		await event('shoes.state');
		expect(page.nodes).toBe(NODES);
	});

	it('nodes are read again for another configuration or choice, not for every state', async () => {
		await open(ON);
		h.getNodes.mockClear();
		// Так идёт запись большого списка: событие на каждую пачку маршрутов.
		for (const pendingRoutes of [200, 100, 0]) {
			h.getState.mockResolvedValue({ ...ON, pendingRoutes });
			await event('shoes.state');
		}
		expect(h.getNodes).not.toHaveBeenCalled();
		h.getState.mockResolvedValue({ ...ON, choices: { g: { tunnel: 't-1' } } });
		await event('shoes.state');
		expect(h.getNodes).toHaveBeenCalledTimes(1);
		h.getState.mockResolvedValue({ ...ON, choices: { g: { tunnel: 't-1' } }, applied: ON.applied + 1 });
		await event('shoes.state');
		expect(h.getNodes).toHaveBeenCalledTimes(2);
	});

	it('coming back to the tab rereads everything', async () => {
		await open(ON);
		for (const fn of [h.getState, h.getModel, h.listTunnels, h.getNodes]) fn.mockClear();
		document.dispatchEvent(new Event('visibilitychange'));
		await flush();
		expect([h.getState, h.getModel, h.listTunnels, h.getNodes].map((fn) => fn.mock.calls.length)).toEqual([1, 1, 1, 1]);
	});

	it('a component that comes up later brings its model too', async () => {
		h.getState.mockRejectedValue(down('starting'));
		h.getModel.mockRejectedValue(down('starting'));
		stop = page.start();
		await flush();
		expect([page.state, page.draft]).toEqual([null, null]);

		h.getState.mockResolvedValue(OFF);
		h.getModel.mockResolvedValue(A);
		await event('modules');
		expect([page.modelError, sites()]).toEqual([null, ['a.example', 'b.example']]);
	});

	it('nothing is read after the page is closed', async () => {
		await open();
		stop();
		h.getState.mockClear();
		await event('shoes.state');
		document.dispatchEvent(new Event('visibilitychange'));
		await flush();
		expect(h.getState).not.toHaveBeenCalled();
	});
});

describe('shoes page: delays', () => {
	const ids = Array.from({ length: 20 }, (_, i) => `t-${i}`);
	const many = model({ rules: ids.map((tunnel) => rule({ domainSuffixes: ['x.example'], target: { tunnel } })) });

	/** Проверки задержки не отвечают, пока тест не ответит за них. */
	function holdDelays(): Deferred<unknown>[] {
		const answers: Deferred<unknown>[] = [];
		h.testDelay.mockImplementation(() => {
			const d = deferred<unknown>();
			answers.push(d);
			return d.promise;
		});
		return answers;
	}

	/** Туннель поднялся, а проверка, начатая при подключении, ещё идёт. */
	async function cameUp() {
		const as = (state: CoreTunnel['state']) => h.listTunnels.mockResolvedValue([{ ...TUNNELS[0], state }]);
		const early = deferred<unknown>();
		h.testDelay.mockReturnValueOnce(early.promise);
		as('starting');
		await open(ON, model({ rules: [rule({ target: { tunnel: 't-1' } })] }));
		as('running');
		await event('tunnels');
		return { as, early };
	}

	// Мутации: не слушать `shoes.ifaces`; слать ключ подключения как туннель → красный.
	it('a connection of the router is read anew by its event and tested by its own id', async () => {
		const as = (state: CoreTunnel['state']) => h.listTunnels.mockResolvedValue([{ ...TUNNELS[0], id: 'iface:PPPoE0', state }]);
		as('stopped');
		await open(ON, model({ rules: [rule({ target: { iface: 'PPPoE0' } })] }));
		expect(h.testDelay.mock.calls).toEqual([[{ iface: 'PPPoE0' }]]);
		as('running');
		await event('shoes.ifaces');
		expect(page.tunnels?.[0].state).toBe('running');
	});

	it('delays are tested once per ready, at most 16 at a time, then nodes are read once', async () => {
		const answers = holdDelays();
		await open(ON, many);
		expect(h.testDelay).toHaveBeenCalledTimes(16);
		await event('shoes.state');
		expect(h.testDelay).toHaveBeenCalledTimes(16);

		h.getNodes.mockClear();
		answers[0].reject(new ApiError('shoes.engine_error', 'm', 502));
		answers[1].resolve({});
		await flush();
		expect(h.testDelay).toHaveBeenCalledTimes(18);
		for (const d of answers) d.resolve({});
		await flush();
		for (const d of answers) d.resolve({});
		await flush();
		expect(h.testDelay.mock.calls.map(([t]) => t.tunnel).sort()).toEqual([...ids].sort());
		expect(h.getNodes).toHaveBeenCalledTimes(1);

		await event('shoes.state');
		expect(h.testDelay).toHaveBeenCalledTimes(20);
		// Движок запустился заново — его история пуста.
		h.getState.mockResolvedValue(OFF);
		await event('shoes.state');
		h.getState.mockResolvedValue(ON);
		await event('shoes.state');
		expect(h.testDelay).toHaveBeenCalledTimes(36);
	});

	it('a tunnel whose delay the engine knows is not tested, not even on the next visit', async () => {
		const known = ids.slice(2).map((id) => ({ id, name: id, delayMs: 0 }));
		h.getNodes.mockResolvedValue({ tunnels: [...known, { id: 't-0', name: 't-0', delayMs: null }], proxies: [], groups: [] });
		await open(ON, many);
		expect(h.testDelay.mock.calls).toEqual([[{ tunnel: 't-0' }], [{ tunnel: 't-1' }]]);
	});

	it('a tunnel said to be connecting is tested though its delay is known, once for each time', async () => {
		const as = (state: CoreTunnel['state']) => h.listTunnels.mockResolvedValue([{ ...TUNNELS[0], id: 't-0', state }]);
		h.getNodes.mockResolvedValue({ tunnels: ids.map((id) => ({ id, name: id, delayMs: 7 })), proxies: [], groups: [] });
		as('starting');
		await open(ON, many);
		expect(page.tunnels![0].state).toBe('running');
		expect(h.testDelay.mock.calls).toEqual([[{ tunnel: 't-0' }]]);
		await event('tunnels');
		expect(h.testDelay).toHaveBeenCalledTimes(1);
		as('running');
		await event('tunnels');
		expect(h.testDelay).toHaveBeenCalledTimes(1);

		// Проверка не прошла — прежняя задержка больше не довод.
		as('starting');
		h.getNodes.mockResolvedValue({ tunnels: [{ id: 't-0', name: 't-0', delayMs: null }], proxies: [], groups: [] });
		await event('tunnels');
		expect(h.testDelay.mock.calls.slice(1)).toContainEqual([{ tunnel: 't-0' }]);
		expect(page.tunnels![0].state).toBe('starting');
	});

	it('members of the groups the engine checks itself are tested when they begin to connect, in one wave', async () => {
		const as = (state: CoreTunnel['state']) =>
			h.listTunnels.mockResolvedValue(['t-a', 't-b', 't-other'].map((id) => ({ ...TUNNELS[0], id, state })));
		const nodes = (delayMs: number | null) =>
			h.getNodes.mockResolvedValue({ tunnels: ['t-a', 't-b'].map((id) => ({ id, name: id, delayMs })), groups: [] });
		as('running');
		nodes(42);
		const groups: Model['groups'] = [
			{ tag: 'fast', kind: 'urlTest', members: members('t-a', 't-b', 't-new') },
			{ tag: 'spare', kind: 'fallback', members: members('t-b', 't-a') },
		];
		await open(ON, model({ groups }));
		// `t-new` движок ещё не проверял — проверит сам.
		expect(h.testDelay).not.toHaveBeenCalled();

		h.getNodes.mockClear();
		as('starting');
		nodes(null);
		await event('tunnels');
		// `t-other` в настройках не упомянут.
		expect(h.testDelay.mock.calls).toEqual([[{ tunnel: 't-a' }], [{ tunnel: 't-b' }]]);
		expect(h.getNodes).toHaveBeenCalledTimes(1);
		expect(page.tunnels!.slice(0, 2).map((t) => t.state)).toEqual(['starting', 'starting']);
		await event('tunnels');
		expect(h.testDelay).toHaveBeenCalledTimes(2);
	});

	it('while a connecting tunnel is being tested its old delay is no proof', async () => {
		const as = (state: CoreTunnel['state']) => h.listTunnels.mockResolvedValue([{ ...TUNNELS[0], state }]);
		const nodes = (delayMs: number | null) => ({ tunnels: [{ id: 't-1', name: 't-1', delayMs }], proxies: [], groups: [] });
		h.getNodes.mockResolvedValue(nodes(248));
		await open(ON, model({ rules: [rule({ target: { tunnel: 't-1' } })] }));
		expect(page.tunnels![0].state).toBe('running');

		const answers = holdDelays();
		as('starting');
		await event('tunnels');
		expect([answers.length, page.tunnels![0].state]).toEqual([1, 'starting']);
		// Узлы перечитаны по другому поводу: задержка в них ещё прежняя.
		h.getState.mockResolvedValue({ ...ON, choices: { g: { tunnel: 't-1' } } });
		await event('shoes.state');
		expect(page.tunnels![0].state).toBe('starting');

		// Проверка ответила, а узлы ещё прежние.
		const fresh = deferred<Nodes>();
		h.getNodes.mockReturnValue(fresh.promise);
		answers[0].resolve({});
		await flush();
		expect(page.tunnels![0].state).toBe('starting');

		// Пока их читали, туннель перезапустили: ответ — о прошлом разе.
		as('stopped');
		await event('tunnels');
		as('starting');
		await event('tunnels');
		expect(answers).toHaveLength(2);
		fresh.resolve(nodes(248));
		await flush();
		expect(page.tunnels![0].state).toBe('starting');

		// Прошёл, а рукопожатия для ядра всё нет.
		h.getNodes.mockResolvedValue(nodes(31));
		answers[1].resolve({});
		await flush();
		expect([answers.length, page.tunnels![0].state]).toEqual([2, 'running']);
		await event('tunnels');
		expect([answers.length, page.tunnels![0].state]).toEqual([2, 'running']);
	});

	it.each<[string, Model]>([
		['named by a rule', model({ rules: [rule({ target: { tunnel: 't-1' } })] })],
		['in a group the engine checks', model({ groups: [{ tag: 'fast', kind: 'urlTest', members: members('t-1', 't-2') }] })],
	])('a tunnel that came up without a delay is tested once more: %s', async (_, saved) => {
		const as = (state: CoreTunnel['state']) => h.listTunnels.mockResolvedValue([{ ...TUNNELS[0], state }]);
		const nodes = (delayMs: number | null) =>
			h.getNodes.mockResolvedValue({ tunnels: [{ id: 't-1', name: 't-1', delayMs }], proxies: [], groups: [] });
		const early = deferred<unknown>();
		h.testDelay.mockReturnValueOnce(early.promise);
		nodes(null);
		as('starting');
		await open(ON, saved);
		as('running');
		await event('tunnels');
		// Начатая проверка ещё идёт.
		expect(h.testDelay.mock.calls).toEqual([[{ tunnel: 't-1' }]]);
		early.reject(new ApiError('shoes.engine_error', 'm', 502));
		await flush();
		expect(h.testDelay.mock.calls).toEqual([[{ tunnel: 't-1' }], [{ tunnel: 't-1' }]]);

		// Не прошла и эта — до следующей перемены всё.
		await event('tunnels');
		await event('shoes.state');
		expect(h.testDelay).toHaveBeenCalledTimes(2);

		// Проверка при подключении удалась — ещё одна не нужна.
		nodes(42);
		as('starting');
		await event('tunnels');
		as('running');
		await event('tunnels');
		expect(h.testDelay).toHaveBeenCalledTimes(3);
	});

	it('a tunnel that came up and was stopped again is not tested', async () => {
		const { as, early } = await cameUp();
		as('stopped');
		await event('tunnels');
		early.resolve({});
		await flush();
		expect(h.testDelay).toHaveBeenCalledTimes(1);
	});

	it('a tunnel that came up is not tested twice when the engine is configured anew', async () => {
		const { as, early } = await cameUp();
		h.getState.mockResolvedValue({ ...ON, applied: ON.applied + 1 });
		await event('shoes.state');
		expect(h.testDelay).toHaveBeenCalledTimes(2);
		early.resolve({});
		await flush();
		expect(h.testDelay).toHaveBeenCalledTimes(2);
	});

	it('the first list of tunnels is not a change: what is being tested is not tested twice', async () => {
		const first = deferred<CoreTunnel[]>();
		h.listTunnels.mockReturnValue(first.promise);
		await open(ON, model({ rules: [rule({ target: { tunnel: 't-1' } })] }));
		expect(h.testDelay).toHaveBeenCalledTimes(1);
		first.resolve([{ ...TUNNELS[0], state: 'starting' }]);
		await flush();
		expect(page.tunnels).toHaveLength(1);
		expect(h.testDelay).toHaveBeenCalledTimes(1);
	});

	it('another configuration of the engine is tested anew, and its old delays are not shown', async () => {
		await open(ON, many);
		expect(h.testDelay).toHaveBeenCalledTimes(20);
		expect(page.nodes).toBe(NODES);

		const nodes = deferred<Nodes>();
		h.getNodes.mockReturnValue(nodes.promise);
		h.getState.mockResolvedValue({ ...ON, applied: ON.applied + 1 });
		await event('shoes.state');
		expect(page.nodes).toBeNull();
		const fresh: Nodes = { tunnels: [], proxies: [], groups: [] };
		h.getNodes.mockResolvedValue(fresh);
		nodes.resolve(fresh);
		await flush();
		expect(h.testDelay).toHaveBeenCalledTimes(40);
		expect(page.nodes).toBe(fresh);
	});

	it('a tunnel that comes with the model later is tested too', async () => {
		await open(ON, many);
		h.testDelay.mockClear();
		h.getModel.mockResolvedValue({ ...many, rules: [...many.rules, rule({ target: { tunnel: 't-new' } })] });
		await event('shoes.model');
		expect(h.testDelay.mock.calls).toEqual([[{ tunnel: 't-new' }]]);
	});

	it('closing the page stops the tests', async () => {
		const answers = holdDelays();
		await open(ON, many);
		stop();
		h.getNodes.mockClear();
		for (const d of answers) d.resolve({});
		await flush();
		expect([h.testDelay.mock.calls.length, h.getNodes.mock.calls.length]).toEqual([16, 0]);
	});
});

describe('shoes page: actions', () => {
	it('the switch asks the module, rereads state and keeps the refusal until routing is on', async () => {
		await open();
		const error = new ApiError('shoes.firc_not_released', 'm', 409);
		const refused = { on: true, error };
		h.enable.mockRejectedValue(error);
		h.getState.mockClear();
		const done = page.setEnabled(true);
		expect(page.toggling).toBe(true);
		void page.setEnabled(false);
		await done;
		expect([h.enable.mock.calls.length, h.disable.mock.calls.length, h.getState.mock.calls.length]).toEqual([1, 0, 1]);
		expect([page.toggling, page.toggleError]).toEqual([false, refused]);
		// Своё же событие об отказе его не гасит.
		await event('shoes.state');
		expect(page.toggleError).toEqual(refused);
		h.getState.mockResolvedValue(ON);
		await event('shoes.state');
		expect(page.toggleError).toBeNull();
	});

	it.each([
		['shoes.firc_not_released', undefined],
		['conflict', { lock: 'FIRC' }],
	])('%s is not told while the state says who has the routes, nor after', async (code, details) => {
		const BUSY = { ...OFF, right: { ...OFF.right, lock: 'FIRC' } };
		const error = new ApiError(code, 'm', 409, details);
		await open();
		h.enable.mockRejectedValue(error);
		const answer = deferred<ShoesState>();
		h.getState.mockReturnValue(answer.promise);
		const done = page.setEnabled(true);
		await flush();
		// Ответ о маршрутах ещё в пути: отказ не мелькает.
		expect([h.enable.mock.calls.length, page.toggling, page.toggleError]).toEqual([1, true, null]);
		answer.resolve(BUSY);
		await done;
		expect([page.toggling, page.toggleError]).toEqual([false, null]);
		h.getState.mockResolvedValue(OFF);
		await event('shoes.state');
		expect(page.toggleError).toBeNull();

		// Никто не держит — причину больше сказать некому. Запустили FIRC и остановили: она уже не о том.
		await page.setEnabled(true);
		expect(page.toggleError).toEqual({ on: true, error });
		h.getState.mockResolvedValue(BUSY);
		await event('modules');
		h.getState.mockResolvedValue(OFF);
		await event('modules');
		expect(page.toggleError).toBeNull();

		// О другом отказе плашка не говорит.
		h.getState.mockResolvedValue(BUSY);
		h.enable.mockRejectedValue(new ApiError('shoes.firc_outdated', 'm', 409));
		await page.setEnabled(true);
		expect(page.toggleError).not.toBeNull();
	});

	it('a refusal to repeat stays beside a working engine until its reason is gone or something else is done', async () => {
		const lastError = { code: 'shoes.rule_list', message: 'm', ruleList: null };
		const failed = { ...ON, lastError };
		await open(failed);
		const refused = { on: true, error: new ApiError('internal', 'm', 500) };
		h.enable.mockRejectedValue(refused.error);
		await page.setEnabled(true);
		expect(page.toggleError).toEqual(refused);
		await event('shoes.state');
		expect(page.toggleError).toEqual(refused);
		h.getState.mockResolvedValue(ON);
		await event('shoes.state');
		expect(page.toggleError).toBeNull();

		h.getState.mockResolvedValue(failed);
		await page.setEnabled(true);
		expect(page.toggleError).toEqual(refused);
		page.edit(moveRule(page.draft!, 0, 1));
		await page.save();
		expect(page.toggleError).toBeNull();
		page.cancel();

		// Следующее нажатие — тоже действие.
		await page.setEnabled(true);
		h.enable.mockResolvedValue(undefined);
		await page.setEnabled(true);
		expect(page.toggleError).toBeNull();
	});

	// Мутация: всегда слать туннель → красный.
	it('proxies stand beside the tunnels and are chosen as proxies', async () => {
		listProxies.mockResolvedValue([proxy()]);
		await open(ON);
		expect(page.tunnels?.map((t) => t.id)).toEqual(['t-1', 'proxy:p1']);
		await page.choose('g', 'proxy:p1');
		expect(h.select.mock.calls).toEqual([['g', { proxy: 'p1' }]]);
	});

	it('a choice rereads nodes, also when it is applied but not kept', async () => {
		await open(ON);
		h.getNodes.mockClear();
		await page.choose('g', 't-1');
		expect(h.select.mock.calls).toEqual([['g', { tunnel: 't-1' }]]);
		expect([h.getNodes.mock.calls.length, page.chooseError, page.choosing]).toEqual([1, null, null]);

		const error = new ApiError('shoes.choice_not_kept', 'm', 500);
		h.select.mockRejectedValue(error);
		h.getModel.mockClear();
		await page.choose('g', 't-1');
		expect([h.getNodes.mock.calls.length, page.chooseError, h.getModel.mock.calls.length]).toEqual([2, { group: 'g', error }, 0]);
	});

	it('the refusal of a choice goes with the model read again and with routing turned on', async () => {
		await open(ON);
		h.select.mockRejectedValue(new ApiError('internal', 'm', 500));
		await page.choose('g', 't-1');
		await event('shoes.state');
		expect(page.chooseError).not.toBeNull();
		await event('shoes.model');
		expect(page.chooseError).toBeNull();

		await page.choose('g', 't-1');
		h.enable.mockRejectedValueOnce(new ApiError('internal', 'm', 500));
		await page.setEnabled(true);
		expect(page.chooseError).not.toBeNull();
		h.enable.mockResolvedValue(undefined);
		await page.setEnabled(true);
		expect(page.chooseError).toBeNull();
	});

	it('a choice in a group that is gone rereads the model', async () => {
		await open(ON);
		h.getModel.mockClear();
		h.select.mockRejectedValue(new ApiError('not_found', 'm', 404));
		await page.choose('g', 't-1');
		expect(h.getModel).toHaveBeenCalledTimes(1);
	});
});

it('no timers', async () => {
	const interval = vi.spyOn(globalThis, 'setInterval');
	const timeout = vi.spyOn(globalThis, 'setTimeout');
	await open(ON, model({ rules: [rule({ domainSuffixes: ['x.example'], target: { tunnel: 't-1' } })] }));
	page.edit(putRule(page.draft!, null, rule({ quic: true })));
	await page.save();
	await page.setEnabled(false);
	h.getState.mockRejectedValue(down('failed'));
	await event('modules');
	expect(interval).not.toHaveBeenCalled();
	// Единственный таймер — склейка событий реестра, общая для всех страниц.
	expect(timeout.mock.calls.map(([, ms]) => ms)).toEqual([LISTENER_COALESCE_MS]);
});
