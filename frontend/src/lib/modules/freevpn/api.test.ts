// @vitest-environment node
import { readFileSync } from 'node:fs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
	getCheckLog,
	getKmodAvailable,
	getState,
	getTargets,
	listCoreTunnels,
	saveCheck,
	saveConfig,
	setAutoswap,
	setTunnelEnabled,
	startGetWarp,
	stopGetWarp,
} from './api';
import { STATE_DONE, STATE_FAILED, STATE_UNKNOWN_CREATE, STATE_UNKNOWN_SWAP, TARGETS } from './fixtures.test-helper';

const fetchMock = vi.fn();

const answer = (body: string | null, status = 200) => fetchMock.mockResolvedValueOnce(new Response(body, { status }));

/** Единственный отправленный запрос. */
function sent(): { method: string; url: string; body: unknown } {
	expect(fetchMock).toHaveBeenCalledTimes(1);
	const [url, init] = fetchMock.mock.calls[0];
	return { method: init.method, url, body: init.body === undefined ? undefined : JSON.parse(init.body) };
}

beforeEach(() => {
	vi.stubGlobal('fetch', fetchMock);
});

afterEach(() => {
	fetchMock.mockReset();
	vi.unstubAllGlobals();
	vi.unstubAllEnvs();
});

describe('freevpn api', () => {
	it('getState reads the module body', async () => {
		answer(STATE_DONE);
		const s = await getState();
		expect(sent()).toMatchObject({ method: 'GET', url: '/api/m/freevpn/state' });
		expect(s.getWarp).toMatchObject({ runId: 1, startedAtUnix: 1798124135, running: false, stage: 'done', maskTotal: 0, accountCreated: true });
		expect(s.getWarp.result?.tunnelId).toBe('t-gwaaaa');
		expect(s.getWarp.selectedHit).toMatchObject({ colo: 'HEL', pingMs: 19 });
		expect(s.config.excludeColos).toEqual(['DME', 'LED']);
		expect(s.account?.publicKey).toBe(s.tunnelAccounts[0].account.publicKey);
		expect(s.owned).toEqual(['t-gwaaaa']);
		expect([s.scannerAvailable, s.fetchAvailable, s.keyChangeUnconfirmed]).toEqual([true, true, false]);
	});

	it('getState reads a failure and an unconfirmed outcome', async () => {
		answer(STATE_FAILED);
		expect((await getState()).getWarp).toMatchObject({
			running: false,
			stage: 'failed',
			failedStage: 'search',
			errorCode: 'freevpn.no_working_attempt',
			fallbackHit: { endpoint: '162.159.192.12:2408', colo: 'DME', pingMs: 12 },
		});
		answer(STATE_UNKNOWN_CREATE);
		expect((await getState()).getWarp).toMatchObject({ running: false, stage: 'unknown', failedStage: 'create' });
		answer(STATE_UNKNOWN_SWAP);
		expect((await getState()).getWarp).toMatchObject({ running: false, stage: 'unknown', failedStage: 'swap', targetId: 't-swpaaa' });
	});

	it('getTargets reads places and masking', async () => {
		answer(TARGETS);
		const { targets, obfuscationSources } = await getTargets();
		expect(sent()).toMatchObject({ method: 'GET', url: '/api/m/freevpn/targets' });
		expect(targets[0]).toMatchObject({
			id: 't-plcaaa',
			mode: 'kernel',
			endpoint: '162.159.192.1:2408',
			addressV4: '172.16.0.2',
			colo: 'HEL',
			isWarp: true,
			owned: true,
			state: 'running',
			stale: false,
		});
		expect(targets[1].owned).toBe(false);
		expect(obfuscationSources[0]).toMatchObject({ id: 't-plcaaa', generated: false, awg: { signatureProfile: 'custom', jc: 4, i1: '<b 0x01>' } });
	});

	it('getTargets asks for a fresh list of the router when told to', async () => {
		answer(TARGETS);
		await getTargets(true);
		expect(sent()).toMatchObject({ method: 'GET', url: '/api/m/freevpn/targets?fresh=true' });
	});

	it('startGetWarp sends an empty object by default and only the given fields', async () => {
		answer('{}');
		await startGetWarp();
		expect(sent()).toEqual({ method: 'POST', url: '/api/m/freevpn/get-warp/start', body: {} });
		fetchMock.mockClear();
		answer('{}');
		await startGetWarp({ mode: undefined, targetId: 't-1' });
		expect(sent().body).toEqual({ targetId: 't-1' });
		fetchMock.mockClear();
		answer('{}');
		await startGetWarp({ endpoints: ['1.2.3.4:500'], excludeColos: [] });
		expect(sent().body).toEqual({ endpoints: ['1.2.3.4:500'], excludeColos: [] });
	});

	it('stopGetWarp sends runId', async () => {
		answer('{"stopped":true}');
		await stopGetWarp(7);
		expect(sent()).toEqual({ method: 'POST', url: '/api/m/freevpn/get-warp/stop', body: { runId: 7 } });
	});

	it('saveConfig sends the patch and returns the saved settings', async () => {
		answer('{"excludeColos":[],"awg":{}}');
		expect((await saveConfig({ excludeColos: [] })).excludeColos).toEqual([]);
		expect(sent()).toEqual({ method: 'POST', url: '/api/m/freevpn/config', body: { excludeColos: [] } });
	});

	it('setAutoswap names the tunnel and returns its row', async () => {
		answer('{"tunnelId":"t-1","enabled":false,"phase":"idle","total":0,"swaps":[]}');
		expect((await setAutoswap('t-1', false)).enabled).toBe(false);
		expect(sent()).toEqual({ method: 'POST', url: '/api/m/freevpn/autoswap', body: { tunnelId: 't-1', enabled: false } });
	});

	it('checks are read and set in the core', async () => {
		answer('{"entries":[],"next":1700}');
		expect((await getCheckLog('t-1', 1698)).next).toBe(1700);
		expect(sent()).toMatchObject({ method: 'GET', url: '/api/pingcheck/log?id=t-1&after=1698' });
		fetchMock.mockClear();
		answer('{"entries":[],"next":0}');
		await getCheckLog(undefined, 0, 40);
		expect(sent()).toMatchObject({ url: '/api/pingcheck/log?after=0&last=40' });
		fetchMock.mockClear();
		answer('{}');
		await saveCheck('t-1', { intervalSec: 60 });
		expect(sent()).toEqual({ method: 'PUT', url: '/api/tunnels/t-1', body: { check: { intervalSec: 60 } } });
	});

	it('setTunnelEnabled posts start or stop to the core path', async () => {
		answer(null, 204);
		await setTunnelEnabled('t-1', true);
		expect(sent()).toEqual({ method: 'POST', url: '/api/tunnels/t-1/start', body: undefined });
		fetchMock.mockClear();
		answer(null, 204);
		await setTunnelEnabled('t-1', false);
		expect(sent().url).toBe('/api/tunnels/t-1/stop');
	});

	it('core reads go to the core path', async () => {
		// Пример контракта ядра, его же сверяет awgm-proto.
		const tunnel = readFileSync(new URL('../../../../../rust/crates/awgm-proto/testdata/tunnel.json', import.meta.url), 'utf-8');
		answer(`[${tunnel}]`);
		const [t] = await listCoreTunnels();
		expect(sent().url).toBe('/api/tunnels');
		expect(t).toMatchObject({ id: 't-7f3k2q', enabled: true, state: 'running', handshake: 1797800000, rx: 0, tx: 0, stale: false });
		expect(t.check).toMatchObject({
			settings: { enabled: true, intervalSec: 30, failThreshold: 3, excludeColos: ['DME'] },
			state: 'down',
			fails: 4,
			failingSince: 1797799910,
			last: { at: 1797800000, ok: false, latencyMs: 41, colo: 'DME', cause: 'skipped_place' },
		});
		fetchMock.mockClear();
		// Чистый роутер: ещё не загружен, но загрузится с первым туннелем.
		answer('{"loaded":false,"available":true,"loadedVersion":null,"diskVersion":null,"restartNeeded":false}');
		expect(await getKmodAvailable()).toBe(true);
		expect(sent().url).toBe('/api/kmod');
	});
});
