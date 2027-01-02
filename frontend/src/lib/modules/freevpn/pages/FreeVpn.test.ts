// Страница целиком: настоящие стор, запросы и компоненты, подменён только `fetch` — телами,
// записанными тестами модуля.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { get } from 'svelte/store';

const nav = await vi.hoisted(async () => {
	const { writable } = await import('svelte/store');
	const page = writable({ url: new URL('http://router/free-vpn') });
	return { page, goto: vi.fn(async (href: string) => page.set({ url: new URL(href, 'http://router') })) };
});
vi.mock('$app/stores', () => ({ page: nav.page }));
vi.mock('$app/navigation', () => ({ goto: nav.goto }));
vi.mock('$lib/api/events', () => import('$lib/test-utils/coreStream'));

import en from '../../../../../messages/en.json';
import ru from '../../../../../messages/ru.json';
import type { SystemInfo } from '$lib/api/tunnels';
import { m } from '$lib/i18n';
import type { AutoswapRow, FreevpnState, FreevpnTargets, GetWarpStatus, StatusCode, TunnelCheck, TunnelTarget } from '$lib/modules/freevpn/api';
import {
	STATE_DONE,
	STATE_FAILED,
	STATE_UNKNOWN_CREATE,
	TARGETS,
	parseState,
	parseTargets,
} from '$lib/modules/freevpn/fixtures.test-helper';
import { NOW, auto, check, down, entry, status } from '$lib/modules/freevpn/rows.test-helper';
import { notifications } from '$lib/stores/notifications';
import { sys } from '$lib/utils/backendAvailability.test-helper';
import Page from './FreeVpn.svelte';
import { event, stream } from '$lib/test-utils/coreStream';

const done = parseState(STATE_DONE);
const failed = parseState(STATE_FAILED);
const recorded = parseTargets(TARGETS);
const [warp] = recorded.targets;
const ROUTES = [{ name: 'usb0', label: 'USB-модем', kind: 'wan', up: true }];
/** Подключение в этом состоянии: состояние говорит модуль. */
const told = (code: StatusCode): TunnelTarget => ({ ...warp, status: status(code) });
const second: TunnelTarget = { ...warp, id: 't-2', name: 'WARP 2', colo: 'FRA' };

let nextRun = 1000;
/** Операция с новым временем начала: каждый запуск свой. */
const run = (over: Partial<GetWarpStatus>): GetWarpStatus => ({
	runId: 1,
	startedAtUnix: nextRun++,
	running: true,
	stage: 'account',
	maskTotal: 0,
	accountCreated: false,
	aborted: false,
	...over,
});
const idle = run({ running: false, stage: 'idle', runId: 0 });

/** Что отвечает роутер; тест меняет и шлёт событие. */
let server: { state: FreevpnState; targets: TunnelTarget[]; system: SystemInfo | null; masking: FreevpnTargets['obfuscationSources']; check: TunnelCheck };
/** Изменяющие запросы: путь и тело. */
let sent: [string, unknown][];
const answers = new Map<string, () => Response>();

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status });

async function fetchMock(url: string, init: RequestInit = {}): Promise<Response> {
	const path = url.replace('/api/m/freevpn', '').replace('?fresh=true', '');
	if (init.method !== 'GET') sent.push([path, init.body ? JSON.parse(String(init.body)) : undefined]);
	const custom = answers.get(path);
	if (custom) return custom();
	if (path.startsWith('/api/pingcheck/log?')) return json({ entries: [entry(1), entry(2)], next: 2 });
	switch (path) {
		case '/state':
			return json(server.state);
		case '/targets':
			return json({ targets: server.targets, obfuscationSources: server.masking, routes: ROUTES, usedIpv4: [], usedIpv4By: [] });
		case '/api/tunnels':
			return json(server.targets.map((t) => ({ id: t.id, enabled: true, state: 'running', rx: 0, tx: 0, stale: false, check: server.check })));
		case '/api/wan':
			return json([]);
		case '/api/system':
			return server.system ? json(server.system) : json({ code: 'internal', message: 'x' }, 500);
		case '/get-warp/start': {
			const { targetId } = JSON.parse(String(init.body));
			server.state = { ...server.state, getWarp: run({ runId: server.state.getWarp.runId + 1, targetId }) };
			return json(server.state.getWarp);
		}
		case '/get-warp/stop':
			return json({ stopped: true });
		case '/autoswap': {
			const { tunnelId, enabled } = JSON.parse(String(init.body));
			const swap: AutoswapRow = { ...server.state.autoswap.find((a) => a.tunnelId === tunnelId)!, enabled };
			server.state = { ...server.state, autoswap: [swap] };
			return json(swap);
		}
		case '/config':
			server.state = { ...server.state, config: { ...server.state.config, ...JSON.parse(String(init.body)) } };
			return json(server.state.config);
		default:
			return new Response(null, { status: 204 });
	}
}

const settle = () => vi.advanceTimersByTimeAsync(0);
/** Модуль перешёл в новое состояние и сообщил об этом. */
async function becomes(getWarp: Partial<GetWarpStatus>, over: Partial<FreevpnState> = {}) {
	server.state = { ...server.state, getWarp: { ...server.state.getWarp, ...getWarp }, ...over };
	await event('freevpn.state');
}
async function open() {
	const r = render(Page);
	await settle();
	return r.container;
}
async function press(name: string | RegExp) {
	screen.getByRole<HTMLButtonElement>('button', { name }).click();
	await settle();
}
/** «Изменить» в строке дополнительных настроек. */
async function edit(row: string) {
	screen.getByText(row).nextElementSibling!.querySelector('button')!.click();
	await settle();
}
const button = (name: string) => screen.queryByRole('button', { name });
const text = () => document.body.textContent ?? '';
const current = () => document.querySelector('[aria-current="step"]')?.textContent;
const warnings = () => get(notifications).filter((n) => n.type === 'warning');

const GET = 'Получить WARP';
const SWITCH = 'Сменить сервер';

beforeEach(() => {
	vi.useFakeTimers();
	vi.stubGlobal('fetch', vi.fn(fetchMock));
	server = {
		state: { ...done, account: null, tunnelAccounts: [], owned: [], getWarp: idle },
		targets: [],
		masking: [],
		system: sys(true, true),
		check: check(),
	};
	sent = [];
	answers.clear();
	nav.page.set({ url: new URL('http://router/free-vpn') });
	nav.goto.mockClear();
	for (const n of get(notifications)) notifications.remove(n.id);
	localStorage.clear();
});

afterEach(() => {
	cleanup();
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

describe('/free-vpn', () => {
	it('shows the empty state and starts the operation by means of Keenetic', async () => {
		await open();
		expect(text()).toContain('кроме этих городов: Москва, Петербург.');
		await press(GET);
		expect(sent).toEqual([['/get-warp/start', { mode: 'native' }]]);
		expect(current()).toBe('Регистрируем аккаунт');
		expect(button(GET)).toBeNull();
	});

	// Мутации: правило наоборот; вид по прочитанному при открытии.
	it('the kernel module only where the firmware cannot, asked at the click', async () => {
		server.system = null;
		await open();
		server.system = sys(false, true);
		await press(GET);
		expect(sent).toEqual([['/get-warp/start', { mode: 'kernel' }]]);
	});

	it('says why getting is unavailable', async () => {
		server.state = { ...server.state, scannerAvailable: false };
		await open();
		expect(text()).toContain(m.m_freevpn_err_scanner_unavailable());
		expect(button(GET)).toHaveProperty('disabled', true);
	});

	it('moves through steps on invalidation without timers', async () => {
		await open();
		await press(GET);
		await becomes({ stage: 'search' });
		expect(current()).toBe('Ищем быстрый сервер');
		// Нового события нет — и чтений нет, сколько ни жди.
		const reads = vi.mocked(fetch).mock.calls.length;
		server.state = { ...server.state, getWarp: { ...server.state.getWarp, stage: 'create' } };
		await vi.advanceTimersByTimeAsync(600_000);
		expect(vi.mocked(fetch).mock.calls.length).toBe(reads);
		expect(current()).toBe('Ищем быстрый сервер');
		await event('freevpn.state');
		expect(current()).toBe('Создаём подключение');
	});

	it('shows the connection after done and the failure after failed', async () => {
		await open();
		await press(GET);
		server.targets = [warp];
		await becomes({ running: false, stage: 'done' }, { account: done.account });
		expect(text()).toContain('WARP HEL');
		expect(text()).toContain('Хельсинки, Финляндия');
		expect(current()).toBeUndefined();
		cleanup();

		server.targets = [];
		server.state = { ...failed, getWarp: run({ runId: 5 }) };
		await open();
		await becomes(failed.getWarp);
		expect(text()).toContain('Подходящий сервер не нашёлся');
		expect(text()).toContain('Аккаунт и маскировка сохранены.');
		expect(button(GET)).toBeNull();
		expect(button(m.common_close())).toBeNull();
	});

	it('an unknown outcome leaves the button under it', async () => {
		server.state = parseState(STATE_UNKNOWN_CREATE);
		await open();
		expect(text()).toContain('Результат неизвестен');
		expect(button(GET)).toHaveProperty('disabled', false);
		await press(m.common_close());
		expect(text()).not.toContain('Результат неизвестен');
	});

	it('switch server starts the operation with targetId and shows progress above the connection', async () => {
		server.targets = [warp];
		await open();
		await press(SWITCH);
		expect(sent).toEqual([['/get-warp/start', { targetId: 't-plcaaa' }]]);
		expect(text()).toContain('Меняем сервер у подключения «WARP HEL»');
		const step = document.querySelector('[aria-current="step"]')!;
		const server_ = screen.getByText('Хельсинки, Финляндия');
		expect(step.compareDocumentPosition(server_) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
		expect(button(SWITCH)).toHaveProperty('disabled', true);
	});

	it('asks before the switch replaces the masking of the connection', async () => {
		server.targets = [warp];
		server.masking = recorded.obfuscationSources;
		await open();
		await press(SWITCH);
		expect(sent).toEqual([]);
		expect(screen.getByRole('dialog').textContent).toContain('«WARP HEL»');
		await press(m.common_cancel());
		expect(sent).toEqual([]);
		await press(SWITCH);
		const [confirm] = [...screen.getByRole('dialog').querySelectorAll('button')].filter((b) => b.textContent?.trim() === SWITCH);
		confirm.click();
		await settle();
		expect(sent).toEqual([['/get-warp/start', { targetId: 't-plcaaa' }]]);
	});

	it('switches without a question when the masking was picked for the connection', async () => {
		server.targets = [warp];
		server.masking = recorded.obfuscationSources.map((s) => ({ ...s, generated: true }));
		await open();
		await press(SWITCH);
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(sent).toEqual([['/get-warp/start', { targetId: 't-plcaaa' }]]);
	});

	it('fallback link starts with the fallback server and no exclusions', async () => {
		server.state = failed;
		await open();
		await press('Подключиться через Москву, 12 мс');
		const server_ = { endpoints: ['162.159.192.12:2408'], excludeColos: [] };
		expect(sent).toEqual([['/get-warp/start', { ...server_, mode: 'native' }]]);
		cleanup();

		server.targets = [warp];
		server.state = { ...failed, getWarp: { ...failed.getWarp, targetId: warp.id } };
		await open();
		expect(text()).toContain('Подключение «WARP HEL» осталось на прежнем.');
		await press('Подключиться через Москву, 12 мс');
		expect(sent[1]).toEqual(['/get-warp/start', { ...server_, targetId: warp.id }]);
	});

	it('retry repeats the failed kind of run', async () => {
		server.targets = [warp];
		server.state = { ...failed, getWarp: { ...failed.getWarp, targetId: warp.id } };
		await open();
		await press('Повторить поиск');
		expect(sent).toEqual([['/get-warp/start', { targetId: warp.id }]]);
		cleanup();

		server.targets = [];
		server.state = failed;
		await open();
		await press('Повторить поиск');
		expect(sent[1]).toEqual(['/get-warp/start', { mode: 'native' }]);
	});

	it('a created tunnel that did not connect is shown, and the retry switches its server', async () => {
		server.targets = [told('checking')];
		const result = { tunnelId: warp.id, name: warp.name, endpoint: warp.endpoint, accountReused: false };
		const silent = { ...failed.getWarp, failedStage: 'create' as const, errorCode: 'freevpn.not_connected', fallbackHit: undefined, result };
		server.state = { ...failed, getWarp: silent };
		let state = 'starting';
		answers.set('/api/tunnels', () => json([{ id: warp.id, enabled: true, state, rx: 0, tx: 0, stale: false, check: check({ state: state === 'running' ? 'ok' : 'waiting' }) }]));
		await open();
		expect(text()).toContain(m.m_freevpn_err_not_connected());
		expect(text()).toContain(warp.name);
		await press(m.common_retry());
		expect(sent).toEqual([['/get-warp/start', { targetId: warp.id }]]);
		cleanup();

		// Подключился после срока проверки.
		server.state = { ...failed, getWarp: silent };
		state = 'running';
		server.targets = [warp];
		await open();
		expect(text()).not.toContain(m.m_freevpn_err_not_connected());
		expect(text()).toContain(warp.name);
	});

	it('a failed switch of a deleted connection does not lock the page', async () => {
		server.state = { ...failed, getWarp: { ...failed.getWarp, targetId: 't-gone' } };
		await open();
		expect(text()).not.toContain('Другой сервер не нашёлся');
		// Конца этой смены здесь не видели — говорить не о чем.
		expect(warnings()).toEqual([]);
		await press(GET);
		expect(sent).toEqual([['/get-warp/start', { mode: 'native' }]]);
	});

	const refused: Partial<GetWarpStatus> = { running: false, stage: 'failed', failedStage: 'swap', errorCode: 'freevpn.router_refused' };
	const GONE = 'Сервер не сменили: подключение удалили.';

	it('a connection the module did not find is announced once, even if the run was not seen', async () => {
		server.targets = [];
		server.state = { ...server.state, getWarp: run({ ...refused, targetId: 't-gone', errorCode: 'freevpn.tunnel_gone' }) };
		await open();
		expect(warnings().map((n) => n.message)).toEqual([GONE]);
		expect(text()).not.toContain('Сменить сервер не удалось');
		expect(button(GET)).toHaveProperty('disabled', false);
		cleanup();
		await open();
		expect(warnings()).toHaveLength(1);
	});

	it('a refused new connection names the firmware, the words of the router wait under the details', async () => {
		server.system = sys(false, false);
		await open();
		await press(GET);
		await becomes({ ...refused, failedStage: 'create', error: 'nativewg — только на KeeneticOS 5.02.A.11' });
		expect(text()).toContain('Роутер не принял новое подключение');
		expect(text()).toContain(m.m_freevpn_fail_firmware());
		expect(document.querySelector('details')?.textContent).toContain('nativewg — только на KeeneticOS 5.02.A.11');
		expect(warnings()).toEqual([]);
	});

	it('an operation cancelled elsewhere or cut by a restart does not vanish silently', async () => {
		await open();
		await press(GET);
		await becomes({ running: false, stage: 'cancelled', aborted: true });
		await event('freevpn.state');
		expect(warnings().map((n) => n.message)).toEqual(['Получение WARP отменили.']);
		expect(button(GET)).toHaveProperty('disabled', false);

		server.targets = [warp];
		await event('tunnels');
		await press(SWITCH);
		await becomes({ running: false, stage: 'cancelled' });
		expect(warnings().at(-1)?.message).toBe('Смену сервера отменили.');

		await press(SWITCH);
		await becomes(idle);
		expect(warnings().map((n) => n.message).slice(2)).toEqual(['Операция прервалась. Проверьте подключения.']);
	});

	it('an old cancelled run is not news', async () => {
		server.state = { ...server.state, getWarp: run({ running: false, stage: 'cancelled' }) };
		await open();
		expect(warnings()).toEqual([]);
	});

	it('a connection deleted during the switch is announced once', async () => {
		server.targets = [warp];
		await open();
		await press(SWITCH);
		server.targets = [];
		await event('tunnels');
		expect(text()).toContain('Меняем сервер. Можно уйти со страницы: смена продолжится.');
		expect(warnings()).toEqual([]);
		await becomes(refused);
		expect(button(GET)).toHaveProperty('disabled', false);
		await event('freevpn.state');
		expect(warnings().map((n) => n.message)).toEqual([GONE]);
	});

	it('says nothing about the connection until the list is read', async () => {
		server.targets = [warp];
		await open();
		await press(SWITCH);
		answers.set('/targets', () => json({ code: 'freevpn.tunnels_unavailable', message: '' }, 502));
		await becomes(refused);
		expect(text()).toContain('Роутер не принял смену сервера');
		expect(text()).not.toMatch(/осталось на прежнем|удалили/);
		expect(warnings()).toEqual([]);
		answers.clear();
		server.targets = [];
		await event('tunnels');
		expect(warnings().map((n) => n.message)).toEqual([GONE]);
	});

	it('a connection missing only from the outdated list is not called deleted', async () => {
		server.targets = [warp];
		await open();
		// Другое устройство завело второе подключение и меняет ему сервер, а список здесь не читается.
		answers.set('/targets', () => json({ code: 'freevpn.tunnels_unavailable', message: '' }, 502));
		await becomes(run({ runId: 9, targetId: second.id, stage: 'swap' }));
		await becomes(refused);
		expect(warnings()).toEqual([]);
		answers.clear();
		server.targets = [warp, second];
		await event('tunnels');
		expect(text()).toContain('Подключение «WARP 2» осталось на прежнем.');
		expect(warnings()).toEqual([]);
	});

	it('a connection that survived the refused switch stays named, its later deletion is not news', async () => {
		server.targets = [warp];
		await open();
		await press(SWITCH);
		await becomes(refused);
		expect(text()).toMatch(/Роутер не принял смену сервера\s*Подключение «WARP HEL» осталось на прежнем\./);
		server.targets = [];
		await event('tunnels');
		expect(button(GET)).not.toBeNull();
		expect(warnings()).toEqual([]);
	});

	it('the masking question closes when its connection is deleted', async () => {
		server.targets = [warp];
		server.masking = recorded.obfuscationSources;
		await open();
		await press(SWITCH);
		await event('tunnels');
		expect(screen.getByRole('dialog').textContent).toContain('«WARP HEL»');
		server.targets = [];
		await event('tunnels');
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(warnings().map((n) => n.message)).toEqual([GONE]);
		expect(sent).toEqual([]);
	});

	it('second run keeps the table and shows progress above it', async () => {
		server.targets = [warp, second];
		await open();
		await press('+ Добавить WARP');
		expect(sent).toEqual([['/get-warp/start', { mode: 'native' }]]);
		expect(text()).toContain(m.m_freevpn_progress_leave());
		const table = screen.getByRole('table');
		expect(table.textContent).toContain('WARP 2');
		expect(document.querySelector('[aria-current="step"]')!.compareDocumentPosition(table) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
	});

	it('the name in the table opens the same view with a way back', async () => {
		server.targets = [warp, second];
		await open();
		await press('WARP 2');
		expect(nav.goto).toHaveBeenCalledWith('/free-vpn?t=t-2');
		expect(screen.queryByRole('table')).toBeNull();
		expect(text()).toContain('Франкфурт, Германия');
		expect(screen.getByRole('link', { name: m.common_back() }).getAttribute('href')).toBe('/free-vpn');
		await press(m.m_more_show());
		expect(button('Добавить второй WARP')).toBeNull();
	});

	it('cancels the run on the screen and keeps the button busy until it ends', async () => {
		server.state = { ...server.state, getWarp: run({ runId: 7 }) };
		await open();
		await press('Отменить');
		expect(sent).toEqual([['/get-warp/stop', { runId: 7 }]]);
		expect(button('Отменить')).toHaveProperty('disabled', true);
		await becomes({ running: false, stage: 'cancelled' });
		expect(button(GET)).toHaveProperty('disabled', false);
		// Отменили здесь же — рассказывать нечего.
		expect(warnings()).toEqual([]);
	});

	it('dismissed failure stays hidden until the next run, also after a reload', async () => {
		server.targets = [warp];
		server.state = failed;
		await open();
		const title = 'Подходящий сервер не нашёлся';
		expect(text()).toContain(title);
		await press(m.common_close());
		await event('freevpn.state');
		expect(text()).not.toContain(title);
		cleanup();
		await open();
		expect(text()).toContain('WARP HEL');
		expect(text()).not.toContain(title);
		// Модуль перезапустился: номер тот же, запуск другой.
		await becomes({ startedAtUnix: failed.getWarp.startedAtUnix + 60 });
		expect(text()).toContain(title);
	});

	it('license warnings are announced once per run, also in a new tab', async () => {
		server.targets = [warp];
		const result = { tunnelId: warp.id, name: warp.name, endpoint: '', accountReused: false };
		server.state = { ...done, getWarp: run({ running: false, stage: 'done', result: { ...result, warnings: ['device_limit'] } }) };
		await open();
		expect(warnings().map((n) => n.message)).toEqual([m.m_freevpn_warn_device_limit()]);
		await event('freevpn.state');
		expect(warnings()).toHaveLength(1);
		cleanup();
		// Новая вкладка: у неё своё хранилище сеанса.
		sessionStorage.clear();
		await open();
		expect(warnings()).toHaveLength(1);
		await becomes(run({ running: false, stage: 'done', result: { ...result, warnings: ['unverified'] } }));
		expect(warnings().map((n) => n.message)).toEqual([m.m_freevpn_warn_device_limit(), m.m_freevpn_warn_unverified()]);
	});

	it('license warnings are announced even when the browser gives no storage', async () => {
		const denied = () => {
			throw new DOMException('denied', 'SecurityError');
		};
		vi.stubGlobal('localStorage', { getItem: denied, setItem: denied });
		const result = { tunnelId: warp.id, name: warp.name, endpoint: '', accountReused: false, warnings: ['no_key' as const] };
		server.targets = [warp];
		server.state = { ...done, getWarp: run({ running: false, stage: 'done', result }) };
		await open();
		await event('freevpn.state');
		expect(warnings().map((n) => n.message)).toEqual([m.m_freevpn_warn_no_key()]);
	});

	it('a restart of the component keeps the unsaved list', async () => {
		server.targets = [warp];
		await open();
		await press(m.m_more_show());
		await edit(m.m_freevpn_skip());
		await press('Больше не пропускать: Москва (DME)');
		answers.set('/state', () => json({ code: 'module_unavailable', message: '', details: { state: 'starting' } }, 503));
		await event('modules');
		expect(screen.getAllByRole('button', { name: m.common_retry() })).not.toHaveLength(0);
		expect(screen.getByRole('dialog')).not.toBeNull();
		answers.clear();
		await event('modules');
		expect(button('Больше не пропускать: Москва (DME)')).toBeNull();
		await press(m.common_save());
		expect(sent).toEqual([['/config', { excludeColos: ['LED'] }]]);
	});

	it('saving skipped servers updates the row from the response', async () => {
		server.targets = [warp];
		await open();
		await press(m.m_more_show());
		expect(text()).toContain('Москва (DME), Петербург (LED)');
		await edit(m.m_freevpn_skip());
		await press('Больше не пропускать: Москва (DME)');
		// Ответ записи — раньше перечитывания.
		answers.set('/state', () => json({ code: 'unavailable', message: '' }, 503));
		await press(m.common_save());
		expect(sent).toEqual([['/config', { excludeColos: ['LED'] }]]);
		expect(screen.queryByRole('dialog')).toBeNull();
		const row = screen.getByText('Пропускать серверы').nextElementSibling;
		expect(row?.textContent).toMatch(/^\s*Петербург \(LED\)\s+Изменить/);
	});

	it('the connection to search through is saved and shown by its name', async () => {
		server.targets = [warp];
		await open();
		await press(m.m_more_show());
		await edit(m.m_freevpn_via());
		screen.getByRole('dialog').querySelector<HTMLElement>('[aria-haspopup]')!.click();
		flushSync();
		screen.getByRole('option', { name: 'USB-модем' }).click();
		await settle();
		await press(m.common_save());
		expect(sent).toEqual([['/config', { scanInterface: 'usb0' }]]);
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(screen.getByText(m.m_freevpn_via()).nextElementSibling?.textContent).toMatch(/^\s*USB-модем\s+Изменить/);
	});

	it('a refused save keeps the editor and says why', async () => {
		server.targets = [warp];
		await open();
		await press(m.m_more_show());
		await edit(m.m_freevpn_skip());
		answers.set('/config', () => json({ code: 'freevpn.storage_error', message: 'x' }, 500));
		await press('Больше не пропускать: Москва (DME)');
		await press(m.common_save());
		expect(get(notifications).at(-1)?.message).toBe(m.m_freevpn_err_storage_error());
		expect(screen.getByRole('dialog').textContent).toContain('Петербург (LED)');
	});

	it('the switch sends start or stop and re-reads the list', async () => {
		server.targets = [warp];
		await open();
		vi.mocked(fetch).mockClear();
		screen.getByRole<HTMLInputElement>('checkbox', { name: 'Включить «WARP HEL»' }).click();
		await settle();
		expect(sent).toEqual([['/api/tunnels/t-plcaaa/stop', undefined]]);
		expect(vi.mocked(fetch).mock.calls.map(([url]) => url)).toContain('/api/m/freevpn/targets');
	});

	it('a refused start is announced and the button is live again', async () => {
		await open();
		answers.set('/get-warp/start', () => json({ code: 'freevpn.scanner_busy', message: 'x' }, 409));
		await press(GET);
		expect(get(notifications).at(-1)?.message).toBe(m.m_freevpn_err_scanner_busy());
		expect(button(GET)).toHaveProperty('disabled', false);
	});

	it('a failed list is not "no connections"', async () => {
		answers.set('/targets', () => json({ code: 'freevpn.tunnels_unavailable', message: 'targets: x' }, 502));
		await open();
		expect(screen.getByRole('alert').textContent).toContain('Не удалось загрузить: роутер не ответил');
		expect(button(GET)).toBeNull();
		expect(screen.queryByRole('heading', { level: 2 })).toBeNull();
		answers.clear();
		await press(m.common_retry());
		expect(button(GET)).not.toBeNull();
	});

	it('ProtonVPN is below WARP and not on the page of one WARP out of several', async () => {
		const sections = () => screen.getAllByRole('heading', { level: 2 }).map((h) => h.textContent);
		server.targets = [warp, second];
		await open();
		expect(sections()).toEqual(['Cloudflare WARP', 'ProtonVPN']);
		await press('WARP 2');
		expect(sections()).toEqual(['Cloudflare WARP']);
	});

	it('does not offer to sign in to ProtonVPN when the state is out of date', async () => {
		server.targets = [warp];
		await open();
		answers.set('/state', () => json({ code: 'unavailable', message: 'x' }, 503));
		await event('freevpn.state');
		expect(screen.queryByRole('heading', { name: 'ProtonVPN' })).toBeNull();
	});

	it('auto run shows progress, not a failure block', async () => {
		server.targets = [told('swapping')];
		server.check = down();
		const lastAttempt = { at: NOW, cause: 'no_link' as const, result: 'failed' as const, errorCode: 'freevpn.scanner_unavailable' };
		server.state = { ...server.state, autoswap: [auto({ phase: 'running', nextIn: 1, lastAttempt })] };
		await open();
		expect(text()).toContain('Сервер не ответил 28 раз подряд. Ищем другой.');
		expect(document.querySelector('[aria-current="step"]')).toBeNull();
		expect(button('Отменить')).toBeNull();
		// Попытка кончилась ничем: блока «Не получилось» с повтором нет, о ней — в плашке подключения.
		server.state = { ...server.state, autoswap: [auto({ nextIn: 1, lastAttempt })] };
		server.targets = [told('no_link')];
		await event('freevpn.state');
		expect(text()).toContain('Последний поиск не удался.');
		expect(text()).not.toMatch(/Сменить сервер не удалось|Другой сервер не нашёлся/);
		expect(button(m.common_retry())).toBeNull();
		await press('Искать сейчас');
		expect(sent).toEqual([['/get-warp/start', { targetId: warp.id }]]);
	});

	it('no faster server is not a failure: the connection works on the one it has', async () => {
		server.targets = [warp, second];
		server.state = { ...server.state, autoswap: [auto()] };
		await open();
		await press(warp.name);
		await press(SWITCH);
		const kept = { running: false, stage: 'failed' as const, failedStage: 'search' as const, errorCode: 'freevpn.no_faster_server', error: 'x' };
		await becomes(kept);
		const KEPT = 'Сервера быстрее не нашлось, оставили нынешний.';
		expect(screen.getByRole('alert').textContent?.trim()).toMatch(new RegExp(`^${KEPT}\\s*Закрыть$`));
		expect(screen.getByRole('alert').classList).toContain('info');
		expect(text()).not.toContain('не удалось');
		expect(button(m.common_retry())).toBeNull();

		// Задержка выше предела: о ней и об итоге — одной плашкой.
		server.check = check({ slow: true, settings: { maxLatencyMs: 150 }, last: { at: NOW, ok: true, latencyMs: 210 } });
		await event('tunnels');
		expect(screen.getByRole('alert').textContent).toMatch(new RegExp(`Задержка 210 мс, больше предела 150 мс\\.\\s*${KEPT}`));
		expect(text().split('больше предела').length).toBe(2);

		await press(m.common_close());
		expect(text()).not.toContain(KEPT);
		expect(text()).toContain('больше предела');

		// Сервер с тех пор сменила автоподмена — оставленного больше нет.
		await becomes({ startedAtUnix: NOW - 60 });
		expect(text()).toContain(KEPT);
		const swaps = [{ at: NOW, auto: true, slowMs: 210, oldEndpoint: '1.1.1.1:1', newEndpoint: '2.2.2.2:2' }];
		await becomes({}, { autoswap: [auto({ total: 1, swaps })] });
		expect(text()).not.toContain(KEPT);
		expect(text()).not.toContain('не удалось');
	});

	it('switch reflects the response and rolls back on error', async () => {
		server.targets = [told('swapping')];
		server.check = down();
		server.state = { ...server.state, autoswap: [auto({ phase: 'running' })] };
		await open();
		const row = () => screen.getByText('Автоматическая смена').nextElementSibling?.textContent;
		// Состояние не перечитывается: на странице — ответ на само нажатие, а не то, что его поправило.
		const silent = () => json({ code: 'unavailable', message: '' }, 503);
		answers.set('/state', silent).set('/autoswap', () => json({ code: 'freevpn.storage_error', message: 'x' }, 500));
		await press('Не менять автоматически');
		expect(get(notifications).at(-1)?.message).toBe(m.m_freevpn_err_storage_error());
		expect(row()).toContain('Включена');
		expect(button('Не менять автоматически')).toHaveProperty('disabled', false);

		answers.delete('/autoswap');
		await press('Не менять автоматически');
		expect(sent.at(-1)).toEqual(['/autoswap', { tunnelId: warp.id, enabled: false }]);
		expect(row()).toContain('Выключена');
		// Поиск модуль останавливает уже после ответа.
		expect(text()).toContain('Останавливаем поиск.');
		expect(button('Не менять автоматически')).toBeNull();
		answers.delete('/state');
		server.state = { ...server.state, autoswap: [auto({ enabled: false })] };
		server.targets = [told('no_link')];
		await event('freevpn.state');
		expect(button('Найти другой сервер')).not.toBeNull();
	});

	it('settings of the swap go to the core and to the module, only what changed', async () => {
		server.targets = [warp];
		server.state = { ...server.state, autoswap: [auto()] };
		await open();
		const dialog = async (change: () => void) => {
			await press(m.common_edit());
			change();
			await settle();
			await press(m.common_save());
		};
		const lists = vi.mocked(fetch).mock.calls.filter(([url]) => url === '/api/tunnels').length;
		await dialog(() => {
			screen.getByRole('button', { name: 'Менять после' }).click();
			flushSync();
			screen.getByRole('option', { name: '5 неудач подряд' }).click();
		});
		expect(sent).toEqual([[`/api/tunnels/${warp.id}`, { check: { failThreshold: 5 } }]]);
		expect(screen.queryByRole('dialog')).toBeNull();
		// Список перечитан сам, без события ядра.
		expect(vi.mocked(fetch).mock.calls.filter(([url]) => url === '/api/tunnels').length).toBe(lists + 1);

		answers.set('/autoswap', () => json({ code: 'freevpn.storage_error', message: 'x' }, 500));
		await dialog(() => screen.getByRole('dialog').querySelector<HTMLInputElement>('input[type="checkbox"]')!.click());
		expect(sent.slice(1)).toEqual([['/autoswap', { tunnelId: warp.id, enabled: false }]]);
		// Отказ окно не закрывает: ввод цел.
		expect(screen.queryByRole('dialog')).not.toBeNull();

		// Ответ — сразу на странице, даже если состояние не перечиталось.
		answers.delete('/autoswap');
		answers.set('/state', () => json({ code: 'unavailable', message: '' }, 503));
		await press(m.common_save());
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(screen.getByText('Автоматическая смена').nextElementSibling?.textContent).toContain('Выключена');
	});

	it('opens the history of the connection on the screen', async () => {
		server.targets = [warp, second];
		const swaps = [{ at: NOW, auto: true, cause: 'no_link' as const, oldEndpoint: '1.1.1.1:1', newEndpoint: '2.2.2.2:2', oldColo: 'ARN', colo: 'FRA' }];
		server.state = { ...server.state, autoswap: [auto(), auto({ tunnelId: second.id, total: 1, swaps })] };
		await open();
		await press('WARP 2');
		await press('История');
		expect(screen.getByRole('dialog').textContent).toContain('Стокгольм');
		// Итога последней смены ждут, пока проверка идёт; выключили её — уже нет.
		expect(screen.getByRole('dialog').textContent).toContain('Проверяем');
		server.check = check({ state: 'off', last: undefined, settings: { enabled: false } });
		await event('tunnels');
		expect(screen.getByRole('dialog').textContent).toContain('Не проверили');
	});

	it('a switch by hand is told once, above the connection', async () => {
		server.targets = [told('no_link')];
		server.check = down();
		server.state = { ...server.state, autoswap: [auto()] };
		await open();
		expect(text()).toContain('Сервер не отвечает 14 минут.');
		await press('Искать сейчас');
		expect(text()).toContain('Меняем сервер у подключения «WARP HEL»');
		expect(text()).not.toContain('Сервер не отвечает');
	});

	it('no timers: a new check moves the minutes without a request', async () => {
		const intervals = vi.spyOn(globalThis, 'setInterval');
		server.targets = [told('no_link')];
		server.check = down();
		server.state = { ...server.state, autoswap: [auto()] };
		await open();
		expect(text()).toContain('Сервер не отвечает 14 минут.');
		const reads = vi.mocked(fetch).mock.calls.length;
		await vi.advanceTimersByTimeAsync(600_000);
		expect(text()).toContain('Сервер не отвечает 14 минут.');
		const later = down({ last: { at: NOW + 600, ok: false, cause: 'no_link' } });
		for (const fn of stream.get('pingcheck')!) fn({ entry: entry(3, { ok: false, cause: 'no_link' }), check: later });
		await settle();
		expect(text()).toContain('Сервер не отвечает 24 минуты.');
		expect(screen.getByRole('slider').getAttribute('aria-valuetext')).toContain('нет ответа');
		expect(vi.mocked(fetch).mock.calls.length).toBe(reads);
		expect(intervals).not.toHaveBeenCalled();
	});

	it('without internet on the router the server is not blamed', async () => {
		server.targets = [told('paused')];
		server.check = down({ state: 'paused' });
		server.state = { ...server.state, autoswap: [auto()] };
		await open();
		expect(document.querySelector('.badge')?.textContent?.trim()).toBe('Ждёт интернета');
		expect(text()).not.toMatch(/Сервер не отвечает|Нет связи/);
	});

	it('messages carry no internal names', () => {
		const texts = [ru, en].flatMap((dict) => Object.entries(dict).filter(([key]) => key.startsWith('m_freevpn_')));
		expect(texts.length).toBeGreaterThan(100);
		for (const [key, value] of texts) {
			expect(JSON.stringify(value), key).not.toMatch(/masking|warpscout|endpoint|pingcheck|autoswap|run_?id|ndms|colo|модул|манифест|сканер|узел|узл/i);
		}
	});
});
