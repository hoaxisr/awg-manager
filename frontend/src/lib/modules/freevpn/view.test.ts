import { afterEach, describe, expect, it, vi } from 'vitest';
import { m } from '$lib/i18n';
import type { CoreTunnel, GetWarpStatus, TunnelTarget } from './api';
import {
	STATE_DONE,
	STATE_FAILED,
	STATE_UNKNOWN_CREATE,
	STATE_UNKNOWN_SWAP,
	TARGETS,
	parseState,
	parseTargets,
} from './fixtures.test-helper';
import { outage } from './outage';
import { auto, check, down } from './rows.test-helper';
import { statusText } from './status';
import {
	blockedReason,
	connectedSince,
	contactText,
	failure,
	fallbackStart,
	pageView,
	pickMode,
	runKey,
	steps,
	quietEnd,
	retryTarget,
	runNews,
	targetGone,
	tunnelStatus,
	warpRows,
} from './view';

const state = parseState(STATE_DONE);
const {
	targets: [own, foreign],
	obfuscationSources: masking,
} = parseTargets(TARGETS);

const core = (id: string, over: Partial<CoreTunnel> = {}): CoreTunnel => ({
	id,
	enabled: true,
	state: 'running',
	rx: 0,
	tx: 0,
	stale: false,
	check: check(),
	...over,
});
const target = (over: Partial<TunnelTarget>): TunnelTarget => ({ ...own, ...over });
const run = (over: Partial<GetWarpStatus>): GetWarpStatus => ({
	runId: 1,
	startedAtUnix: 100,
	running: true,
	stage: 'account',
	maskTotal: 0,
	accountCreated: false,
	aborted: false,
	...over,
});
const line = (gw: GetWarpStatus) => steps(gw).map((s) => `${s.id}:${s.state}`);

describe('warpRows', () => {
	it('rows include only owned WARP tunnels', () => {
		const rows = warpRows([foreign, own, target({ id: 't-plain', isWarp: false })], [], state, []);
		expect(rows.map((r) => r.id)).toEqual(['t-plcaaa']);
	});

	it('rows join core fields by id', () => {
		const second = target({ id: 't-second', name: 'WARP 2' });
		const rows = warpRows([own, second], [core('t-second', { handshake: 1797800000, rx: 5, tx: 7 })], state, []);
		expect(rows).toHaveLength(2);
		expect(rows[0]).toMatchObject({ id: 't-plcaaa', name: 'WARP HEL', handshake: null, rx: 0, tx: 0, enabled: true, status: 'working' });
		expect(rows[1]).toMatchObject({ id: 't-second', handshake: 1797800000, rx: 5, tx: 7 });
		expect(rows[0]).toMatchObject({ endpoint: '162.159.192.1:2408', colo: 'HEL', addressV4: '172.16.0.2', mode: 'kernel' });
	});

	it('state, reason and stale come from the core', () => {
		const [row] = warpRows([own], [core(own.id, { state: 'error', reason: 'нет WAN', stale: true })], state, []);
		expect(row).toMatchObject({ status: 'error', reason: 'нет WAN', stale: true });
		expect(warpRows([own], [core(own.id, { enabled: false })], state, [])[0]).toMatchObject({ enabled: false, status: 'off' });
	});

	it('without the core answer a stopped tunnel is off', () => {
		for (const s of ['stopped', 'external'] as const) {
			expect(warpRows([target({ state: s })], [], state, [])[0]).toMatchObject({ enabled: false, status: 'off' });
		}
	});

	it('missing place and address are empty strings', () => {
		const bare = target({ colo: undefined, addressV4: undefined });
		expect(warpRows([bare], [], state, [])[0]).toMatchObject({ colo: '', addressV4: '', reason: '' });
	});

	it('account is own only when its key differs from the main one', () => {
		// Запись модуля есть и у туннеля на основном аккаунте.
		const onMain = target({ id: 't-gwaaaa' });
		expect(warpRows([onMain], [], state, [])[0]).toMatchObject({ ownAccount: false, account: { id: 'gw-prim-1' } });

		const upgraded = { ...state, account: { ...state.account!, warpPlus: true } };
		expect(warpRows([onMain], [], upgraded, [])[0].account?.warpPlus).toBe(true);

		const separate = { ...state.account!, id: 'second', publicKey: 'other' };
		const two = { ...state, tunnelAccounts: [{ tunnelMode: 'kernel' as const, tunnelId: 't-gwaaaa', account: separate }] };
		expect(warpRows([onMain], [], two, [])[0]).toMatchObject({ ownAccount: true, account: { id: 'second' } });
		expect(warpRows([own], [], two, [])[0]).toMatchObject({ ownAccount: false, account: { id: 'gw-prim-1' } });
		expect(warpRows([own], [], { ...state, account: null, tunnelAccounts: [] }, [])[0]).toMatchObject({ ownAccount: false, account: null });
	});

	it('own masking is told from the saved one', () => {
		const saved = state.config.awg;
		const flag = (awg: typeof saved, config = saved) =>
			warpRows([own], [], { ...state, config: { ...state.config, awg: config } }, [{ id: own.id, generated: false, awg }])[0].ownMasking;
		expect(warpRows([own], [], state, masking)[0].ownMasking).toBe(true);
		// Подобранную модулем терять не жалко, даже если в настройках уже другая.
		expect(warpRows([own], [], state, [{ ...masking[0], generated: true }])[0].ownMasking).toBe(false);
		expect(flag(saved)).toBe(false);
		expect(flag({ ...saved, i1: '', contentPadding: '' })).toBe(false);
		for (const change of [
			{ jc: 5 },
			{ jmin: 41 },
			{ jmax: 71 },
			{ i5: '<b 0x02>' },
			{ contentPadding: '1-2' },
			{ timingJitter: true },
			{ randomTrailers: true },
			{ disableCookies: true },
		]) {
			expect(flag({ ...saved, ...change }), JSON.stringify(change)).toBe(true);
		}
		// При jc = 0 модуль пишет в туннель нулевые размеры.
		expect(flag({ ...saved, jc: 0, jmin: 0, jmax: 0 }, { ...saved, jc: 0 })).toBe(false);
		expect(warpRows([own], [], state, [])[0].ownMasking).toBe(false);
	});
});

describe('pageView', () => {
	const rows = warpRows([own, target({ id: 't-second' })], [], state, []);
	const s = { data: state, tunnelsLoaded: true, down: null as unknown, loadError: null as unknown };

	it('picks the view', () => {
		expect(pageView({ ...s, down: 'absent', loadError: new Error('x') }, rows)).toBe('down');
		expect(pageView({ ...s, data: null }, [])).toBe('loading');
		expect(pageView({ ...s, data: null, loadError: new Error('x') }, [])).toBe('loadError');
		expect(pageView(s, [])).toBe('empty');
		expect(pageView(s, rows.slice(0, 1))).toBe('one');
		expect(pageView(s, rows)).toBe('many');
	});

	it('an unread list is not an empty one', () => {
		expect(pageView({ ...s, tunnelsLoaded: false }, [])).toBe('loading');
		expect(pageView({ ...s, tunnelsLoaded: false, loadError: new Error('x') }, [])).toBe('loadError');
	});

	it('a failed re-read keeps what is shown', () => {
		expect(pageView({ ...s, loadError: new Error('x') }, rows)).toBe('many');
	});

	it('an empty list after a failed re-read is not "no connections"', () => {
		expect(pageView({ ...s, loadError: new Error('x') }, [])).toBe('loadError');
	});
});

describe('tunnelStatus', () => {
	it('off beats the state', () => {
		for (const s of ['stopped', 'starting', 'running', 'external', 'error'] as const) expect(tunnelStatus(false, s)).toBe('off');
	});

	it('enabled follows the state', () => {
		expect(tunnelStatus(true, 'running')).toBe('working');
		expect(tunnelStatus(true, 'starting')).toBe('connecting');
		// Включён, но ядро ещё не начало поднимать.
		expect(tunnelStatus(true, 'stopped')).toBe('connecting');
		expect(tunnelStatus(true, 'error')).toBe('error');
	});

	it('waiting shows checking', () => {
		expect(tunnelStatus(true, 'running', check({ state: 'waiting', last: undefined }))).toBe('checking');
	});

	it('one failed check keeps working', () => {
		expect(tunnelStatus(true, 'running', check({ state: 'failing', fails: 1 }))).toBe('working');
	});

	it('down is no link until the server answers again', () => {
		expect(tunnelStatus(true, 'running', down())).toBe('noLink');
		expect(tunnelStatus(true, 'running', down({ fails: 0, last: check().last }))).toBe('checking');
	});

	it('paused is not no link', () => {
		const paused = down({ state: 'paused' });
		expect(tunnelStatus(true, 'running', paused)).toBe('paused');
		// Ошибка и выключенное подключение важнее.
		expect(tunnelStatus(true, 'error', paused)).toBe('error');
		expect(tunnelStatus(false, 'stopped', paused)).toBe('off');
		const row = warpRows([own], [core(own.id, { check: paused })], state, [])[0];
		expect(outage(row, 'ru')).toBeNull();
	});

	it('a check that has not begun does not blame the internet', () => {
		// Интерфейс поднимается; настройки или сервер только что сменили; прежняя проба удачна.
		for (const last of [undefined, check().last]) {
			const fresh = check({ state: 'paused', last });
			expect(tunnelStatus(true, 'starting', fresh)).toBe('connecting');
			expect(tunnelStatus(true, 'running', fresh)).toBe('working');
		}
	});

	it('a running search beats the failed check, a stopped tunnel beats both', () => {
		const status = (phase: 'queued' | 'running', over: Partial<CoreTunnel> = {}) =>
			warpRows([own], [core(own.id, { check: down(), ...over })], { ...state, autoswap: [auto({ phase })] }, [])[0].status;
		expect(status('running')).toBe('swapping');
		expect(status('queued')).toBe('noLink');
		expect(status('running', { enabled: false })).toBe('off');
		expect(status('running', { state: 'error' })).toBe('error');
		// Ищут соседу.
		const neighbour = { ...state, autoswap: [auto({ tunnelId: 't-2', phase: 'running' }), auto()] };
		expect(warpRows([own], [core(own.id, { check: down() })], neighbour, [])[0].status).toBe('noLink');
	});

	it('the badge does not call a working link missing', () => {
		const text = (cause: 'no_link' | 'skipped_place' | 'not_warp') =>
			statusText(warpRows([own], [core(own.id, { check: down({ last: { at: 1, ok: false, cause } }) })], state, [])[0]);
		expect([text('no_link'), text('skipped_place'), text('not_warp')]).toEqual(['Нет связи', 'Сервер переехал', 'WARP не работает']);
	});
});

describe('steps', () => {
	it('steps follow module stages', () => {
		expect(line(run({ stage: 'account' }))).toEqual(['account:now', 'search:todo', 'create:todo']);
		expect(line(run({ stage: 'search' }))).toEqual(['account:done', 'search:now', 'create:todo']);
		expect(line(run({ stage: 'masking' }))).toEqual(['account:done', 'search:done', 'masking:now', 'create:todo']);
		expect(line(run({ stage: 'create', maskTotal: 5 }))).toEqual(['account:done', 'search:done', 'masking:done', 'create:now']);
		expect(line(run({ stage: 'create' }))).toEqual(['account:done', 'search:done', 'create:now']);
	});

	it('switching the server has its own steps', () => {
		const swap = (over: Partial<GetWarpStatus>) => line(run({ targetId: 't-1', ...over }));
		expect(swap({ stage: 'account' })).toEqual(['search:now', 'swap:todo']);
		expect(swap({ stage: 'search' })).toEqual(['search:now', 'swap:todo']);
		expect(swap({ stage: 'masking' })).toEqual(['search:done', 'masking:now', 'swap:todo']);
		expect(swap({ stage: 'swap', maskTotal: 5 })).toEqual(['search:done', 'masking:done', 'swap:now']);
	});

	it('a finished run stops where it ended', () => {
		expect(line(state.getWarp)).toEqual(['account:done', 'search:done', 'create:done']);
		const lost = parseState(STATE_FAILED).getWarp;
		expect(line(lost)).toEqual(['account:done', 'search:now', 'create:todo']);
		expect(line({ ...lost, failedStage: 'masking', maskTotal: 3 })).toEqual([
			'account:done',
			'search:done',
			'masking:now',
			'create:todo',
		]);
		expect(line(parseState(STATE_UNKNOWN_SWAP).getWarp)).toEqual(['search:done', 'swap:now']);
	});
});

describe('failure', () => {
	const failed = parseState(STATE_FAILED).getWarp;

	it('describes a failed run with its fallback server', () => {
		expect(failure(failed, '', true)).toEqual({
			outcome: 'failed',
			run: '1:1798124135',
			stage: 'search',
			code: 'freevpn.no_working_attempt',
			text: m.m_freevpn_err_no_working_attempt(),
			reason: '',
			final: false,
			targetId: '',
			written: '',
			fallback: failed.fallbackHit,
		});
		expect(failure({ ...failed, failedStage: 'account', targetId: 't-1', fallbackHit: undefined }, '', true)).toMatchObject({
			stage: 'search',
			targetId: 't-1',
			fallback: null,
		});
	});

	it('an unconfirmed outcome is neither a refusal nor silence', () => {
		expect(failure(parseState(STATE_UNKNOWN_CREATE).getWarp, '', true)).toMatchObject({
			outcome: 'unknown',
			stage: 'create',
			text: m.m_freevpn_unknown_create(),
			targetId: '',
			fallback: null,
		});
		expect(failure(parseState(STATE_UNKNOWN_SWAP).getWarp, '', true)).toMatchObject({
			outcome: 'unknown',
			stage: 'swap',
			text: m.m_freevpn_unknown_swap(),
			targetId: 't-swpaaa',
		});
	});

	it('a refusal carries the words of the router and is not worth repeating', () => {
		const refused = { ...failed, failedStage: 'create' as const, errorCode: 'freevpn.router_refused', error: 'I1–I5: 4000 байт', fallbackHit: undefined };
		expect(failure(refused, '', true)).toMatchObject({ text: '', reason: 'I1–I5: 4000 байт', final: true });
		// Нет модуля ядра — называем прошивку, но не когда о нём неизвестно и не у смены сервера.
		expect(failure(refused, '', false)?.text).toBe(m.m_freevpn_fail_firmware());
		expect(failure(refused, '', null)?.text).toBe('');
		expect(failure({ ...refused, targetId: 't-1' }, '', false)?.text).toBe('');
	});

	it('bad saved data is neither the router nor something entered', () => {
		const bad = { ...failed, errorCode: 'freevpn.invalid_input', error: 'jmin больше jmax' };
		expect(failure(bad, '', true)).toMatchObject({ text: m.m_freevpn_fail_saved_data(), reason: 'jmin больше jmax', final: true });
	});

	it('a tunnel written before the refusal is named, repeated and not created twice', () => {
		const result = { tunnelId: own.id, name: '', endpoint: '', accountReused: false };
		const silent = failure({ ...failed, failedStage: 'create', errorCode: 'freevpn.not_connected', result }, '', true)!;
		expect(silent).toMatchObject({ text: m.m_freevpn_err_not_connected(), stage: 'create', reason: '', final: false, targetId: '', written: own.id });
		const at = (state: CoreTunnel['state']) => warpRows([own], [core(own.id, { state, check: check({ state: state === 'running' ? 'ok' : 'waiting' }) })], parseState(STATE_DONE), []);
		expect(retryTarget(silent, at('starting'))).toBe(own.id);
		expect(retryTarget(silent, [])).toBe('');
		expect(retryTarget({ ...silent, targetId: 't-1' }, [])).toBe('t-1');
		expect(retryTarget({ ...silent, written: '' }, at('starting'))).toBe('');
		// Подключился позже срока: говорить о неудаче больше не о чем.
		expect(connectedSince(silent, at('starting'))).toBe(false);
		expect(connectedSince(silent, at('running'))).toBe(true);
		// Подключался, а потом пропал интернет: неудача запуска тут ни при чём.
		const paused = (handshake?: number) => warpRows([own], [core(own.id, { handshake, check: down({ state: 'paused' }) })], parseState(STATE_DONE), []);
		expect(connectedSince(silent, paused(1797800000))).toBe(true);
		expect(connectedSince(silent, paused())).toBe(false);
		expect(connectedSince({ ...silent, written: '' }, at('running'))).toBe(false);
		expect(connectedSince({ ...silent, outcome: 'unknown' }, at('running'))).toBe(false);
	});

	it('the reason of the router for a tunnel that did not start is under the details', () => {
		const error = { ...failed, errorCode: 'freevpn.tunnel_error', error: 'адрес занят' };
		expect(failure(error, '', true)).toMatchObject({ text: m.m_freevpn_err_tunnel_error(), reason: 'адрес занят', final: false });
	});

	it('an unconfirmed next server of a new tunnel is about the server, not the creation', () => {
		const result = { tunnelId: own.id, name: '', endpoint: '', accountReused: false };
		expect(failure({ ...parseState(STATE_UNKNOWN_CREATE).getWarp, result }, '', true)?.text).toBe(m.m_freevpn_unknown_swap());
	});

	it('the server text stays hidden when the code has its own words', () => {
		expect(failure({ ...failed, errorCode: 'freevpn.upstream_error', error: 'x' }, '', true)).toMatchObject({ reason: '', final: false });
	});

	it('targetGone: only a refused switch whose connection is not in the read list', () => {
		const rows = warpRows([own], [], state, []);
		const swap = failure({ ...failed, targetId: 't-gone' }, '', true)!;
		expect(targetGone(swap, rows, true)).toBe(true);
		expect(targetGone(swap, [], true)).toBe(true);
		expect(targetGone(swap, [], false)).toBe(false);
		expect(targetGone({ ...swap, targetId: own.id }, rows, true)).toBe(false);
		expect(targetGone({ ...swap, targetId: '' }, rows, true)).toBe(false);
		expect(targetGone({ ...swap, outcome: 'unknown' }, rows, true)).toBe(false);
		// Модуль сказал сам — список не нужен.
		expect(targetGone({ ...swap, targetId: own.id, code: 'freevpn.tunnel_gone' }, rows, false)).toBe(true);
	});

	it('is silent about other outcomes and the dismissed run', () => {
		for (const stage of ['cancelled', 'done', 'idle'] as const) expect(failure(run({ running: false, stage }), '', true)).toBeNull();
		expect(failure(run({ stage: 'search' }), '', true)).toBeNull();
		expect(failure(failed, runKey(failed), true)).toBeNull();
		expect(failure({ ...failed, runId: 2 }, runKey(failed), true)).not.toBeNull();
		// Модуль перезапустился, счёт пошёл заново.
		expect(failure({ ...failed, startedAtUnix: failed.startedAtUnix + 60 }, runKey(failed), true)).not.toBeNull();
	});
});

describe('ends without a block', () => {
	const failed = parseState(STATE_FAILED).getWarp;

	it('runNews: a deleted connection and license warnings', () => {
		expect(runNews({ ...failed, errorCode: 'freevpn.tunnel_gone', targetId: 't-1' })).toBe(m.m_freevpn_swap_gone());
		// Новое подключение удалили, пока операция ждала связи.
		expect(runNews({ ...failed, errorCode: 'freevpn.tunnel_gone' })).toBe(m.m_freevpn_err_tunnel_gone());
		expect(runNews(failed)).toBe('');
		const result = { tunnelId: 't-1', name: '', endpoint: '', accountReused: false, warnings: ['no_key' as const, 'free_tier' as const] };
		expect(runNews(run({ running: false, stage: 'done', result }))).toBe(`${m.m_freevpn_warn_no_key()} ${m.m_freevpn_warn_free_tier()}`);
		expect(runNews(run({ stage: 'swap', result }))).toBe('');
	});

	it('quietEnd: cancelled, interrupted, or nothing to say', () => {
		expect(quietEnd(run({ running: false, stage: 'cancelled' }))).toBe(m.m_freevpn_cancelled_get());
		expect(quietEnd(run({ running: false, stage: 'cancelled', targetId: 't-1' }))).toBe(m.m_freevpn_cancelled_swap());
		expect(quietEnd(run({ running: false, stage: 'idle' }))).toBe(m.m_freevpn_interrupted());
		for (const stage of ['done', 'failed', 'unknown'] as const) expect(quietEnd(run({ running: false, stage }))).toBe('');
	});
});

describe('fallbackStart', () => {
	const f = failure(parseState(STATE_FAILED).getWarp, '', true)!;

	it('fallbackStart keeps the target and lifts exclusions', () => {
		expect(fallbackStart({ ...f, targetId: 't-1' }, 'native')).toEqual({
			endpoints: ['162.159.192.12:2408'],
			excludeColos: [],
			targetId: 't-1',
		});
		expect(fallbackStart(f, 'native')).toEqual({ endpoints: ['162.159.192.12:2408'], excludeColos: [], mode: 'native' });
	});

	it('without a fallback server exclusions stay', () => {
		expect(fallbackStart({ ...f, fallback: null }, 'kernel')).toEqual({ mode: 'kernel' });
	});
});

it('pickMode', () => {
	expect([true, false, null].map(pickMode)).toEqual(['kernel', 'native', undefined]);
});

it('blockedReason', () => {
	const bare = { ...state, account: null };
	expect(blockedReason({ ...bare, scannerAvailable: false })).toBe(m.m_freevpn_err_scanner_unavailable());
	expect(blockedReason({ ...bare, fetchAvailable: false })).toBe(m.m_freevpn_no_registration());
	expect(blockedReason(bare)).toBe('');
	// Аккаунт уже есть: регистрировать нечего.
	expect(blockedReason({ ...state, fetchAvailable: false })).toBe('');
});

describe('contactText', () => {
	afterEach(() => void vi.useRealTimers());

	it('names the year only when it is not the current one', () => {
		const at = Date.UTC(2026, 11, 24, 12) / 1000;
		vi.useFakeTimers({ now: Date.UTC(2026, 11, 25, 12) });
		expect(contactText(at)).toMatch(/^24\.12, \d\d:\d\d:\d\d$/);
		vi.setSystemTime(Date.UTC(2027, 0, 5, 12));
		expect(contactText(at)).toMatch(/^24\.12\.2026, \d\d:\d\d:\d\d$/);
		expect(contactText(null)).toBe(m.m_freevpn_no_contact());
	});
});
