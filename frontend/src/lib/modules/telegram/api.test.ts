// @vitest-environment node
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError, onAuthLoss } from '$lib/api/core';
import { m } from '$lib/i18n';
import {
	getConfig,
	getEngines,
	getLimits,
	getState,
	getStatus,
	getUsers,
	postAction,
	putConfig,
	resetTelegram,
	revealUser,
} from './api';

const fetchMock = vi.fn<(input: RequestInfo | URL, init?: RequestInit) => Promise<Response>>();

function jsonResponse(body: unknown, status = 200): Response {
	return new Response(JSON.stringify(body), {
		status,
		headers: { 'Content-Type': 'application/json' },
	});
}

function sent() {
	expect(fetchMock).toHaveBeenCalledTimes(1);
	const [url, init] = fetchMock.mock.calls[0];
	return {
		url: String(url),
		method: init?.method,
		credentials: init?.credentials,
		headers: init?.headers,
		body: typeof init?.body === 'string' ? (JSON.parse(init.body) as unknown) : undefined,
	};
}

function configBody(extra: Record<string, unknown> = {}) {
	return {
		schema: 1,
		enabled: true,
		scenario: 'dual',
		networkPreset: 'static_ip',
		listenPort: 8085,
		adminPort: 8086,
		publicHostname: 'edge.example.com',
		directHost: '127.0.0.1',
		directPort: 8443,
		secretMasked: '********abcdef',
		backend: '127.0.0.1:2398',
		carrierMode: 'websocket',
		upstreamDevice: '',
		upstreams: [],
		tlsDomain: 'example.com',
		legacyActive: false,
		legacySecretMasked: '',
		endpoints: [],
		users: [],
		...extra,
	};
}

function stateBody() {
	return {
		module: 'telegram',
		ready: true,
		status: {
			running: true,
			scenario: 'dual',
			port: 8085,
			directOnline: true,
			rawOnline: false,
			webProxyOnline: true,
			backendOnline: false,
			backendAddr: '127.0.0.1:2398',
			upstreamStatus: 'ok',
			carrierMode: 'websocket',
			publicHost: 'edge.example.com',
			directHost: '127.0.0.1',
			directPort: 8443,
			tlsDomain: 'example.com',
			secretMasked: '********abcdef',
			legacySecretMasked: '',
			legacyActive: false,
			legacyExpiredPendingReconcile: false,
			directWanError: '',
			webProxies: [],
			users: [],
			secret: 'raw-secret',
			listeners: [{ id: 'x', listen: '127.0.0.1:1', secret: 's' }],
			stats: {
				mtproto: { connectedCount: 2 },
				tproxy: { sessionsLive: 1, streamsLive: 3 },
			},
		},
		transport: {
			webTproxy: 'listening',
			directMtproto: 'listening',
			rawMtproto: 'stopped',
			hostNetwork: 'untouched',
			egg: 'hidden',
		},
		listeners: [{ id: 'ep-1', listen: '127.0.0.1:8084', admin: '127.0.0.1:8086' }],
		runtimeError: null,
		tproxyGeneration: 4,
	};
}

beforeEach(() => {
	vi.stubGlobal('fetch', fetchMock);
});

afterEach(() => {
	fetchMock.mockReset();
	vi.unstubAllGlobals();
});

describe('telegram api', () => {
	it('getStatus uses apiFor with same-origin credentials and returns bare status body', async () => {
		fetchMock.mockResolvedValue(jsonResponse({ module: 'telegram', ready: true }));
		expect(await getStatus()).toEqual({ module: 'telegram', ready: true });
		expect(sent()).toMatchObject({
			url: '/api/m/telegram/status',
			method: 'GET',
			credentials: 'same-origin',
		});
	});

	it('getStatus keeps only contract fields', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse({ module: 'telegram', ready: false, secret: 'top-secret' }),
		);
		const status = await getStatus();
		expect(status).toEqual({ module: 'telegram', ready: false });
		expect(status).not.toHaveProperty('secret');
	});

	it('notifies CoreLogin auth-loss listeners on 401 auth_required and session_expired', async () => {
		const seen: string[] = [];
		const off = onAuthLoss((why) => seen.push(why));
		try {
			fetchMock.mockResolvedValueOnce(jsonResponse({ code: 'auth_required', message: 'login' }, 401));
			await expect(getStatus()).rejects.toMatchObject({ code: 'auth_required', status: 401 });
			fetchMock.mockResolvedValueOnce(jsonResponse({ code: 'session_expired', message: 'expired' }, 401));
			await expect(getState()).rejects.toMatchObject({ code: 'session_expired', status: 401 });
			expect(seen).toEqual(['auth_required', 'session_expired']);
		} finally {
			off();
		}
	});

	it('invalid success body maps to invalid_response or bad_response', async () => {
		fetchMock.mockResolvedValueOnce(jsonResponse({ module: 'telegram', ready: 'yes' }));
		const badShape = await getStatus().catch((e: unknown) => e);
		expect(badShape).toBeInstanceOf(ApiError);
		expect(badShape).toMatchObject({ code: 'invalid_response', status: 200 });

		fetchMock.mockResolvedValueOnce(new Response('<html>', { status: 200 }));
		const badJson = await getStatus().catch((e: unknown) => e);
		expect(badJson).toBeInstanceOf(ApiError);
		expect(badJson).toMatchObject({ code: 'bad_response', status: 200 });
	});

	it('error maps code, message, status and details from core/module envelope', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse(
				{ code: 'module_unavailable', message: 'module not ready', details: { state: 'stopped' } },
				503,
			),
		);
		const err = await getStatus().catch((e: unknown) => e);
		expect(err).toBeInstanceOf(ApiError);
		expect(err).toMatchObject({
			code: 'module_unavailable',
			message: 'module not ready',
			status: 503,
			details: { state: 'stopped' },
		});
	});

	it('non-JSON error body maps to bad_response with localized server error', async () => {
		fetchMock.mockResolvedValue(new Response('<html>', { status: 502, statusText: 'Bad Gateway' }));
		const err = await getStatus().catch((e: unknown) => e);
		expect(err).toBeInstanceOf(ApiError);
		expect(err).toMatchObject({
			code: 'bad_response',
			message: m.api_server_error({ status: 502 }),
			status: 502,
		});
	});

	it('rejects a response from another module', async () => {
		fetchMock.mockResolvedValue(jsonResponse({ module: 'hello', ready: true }));
		await expect(getStatus()).rejects.toMatchObject({ code: 'invalid_response' });
	});

	it('getState normalizes contract fields and drops foreign secret fields', async () => {
		fetchMock.mockResolvedValue(jsonResponse(stateBody()));
		const state = await getState();
		expect(sent()).toMatchObject({ url: '/api/m/telegram/state', method: 'GET' });
		expect(state.status.running).toBe(true);
		expect(state.status.stats.mtproto.connectedCount).toBe(2);
		expect(state.transport.webTproxy).toBe('listening');
		expect(state.listeners).toEqual([{ id: 'ep-1', listen: '127.0.0.1:8084', admin: '127.0.0.1:8086' }]);
		expect(JSON.stringify(state)).not.toContain('raw-secret');
		expect(JSON.stringify(state)).not.toContain('hidden');
	});

	it('getState rejects malformed success body', async () => {
		fetchMock.mockResolvedValue(jsonResponse({ module: 'telegram' }));
		await expect(getState()).rejects.toMatchObject({ code: 'invalid_response', status: 200 });
	});

	it('getConfig keeps only public fields', async () => {
		const body = configBody({
			secret: 'raw-secret',
			rawSecret: 'raw-secret',
			coverUpstream: 'http://127.0.0.1:9000',
			users: [
				{ id: 'u1', remark: 'one', secretMasked: '***', enabled: true, createdAt: '', secret: 'x' },
				{ bad: true },
			],
			endpoints: [
				{
					id: 'ep-1',
					hostname: 'a.example',
					listenPort: 8084,
					adminPort: 8086,
					description: '',
					preset: 'static_ip',
					carrierMode: 'websocket-lanes',
					isCdn: false,
					enabled: true,
					externalBackend: false,
					publicUpstream: '',
					basePath: '',
					secret: 'endpoint-secret',
				},
			],
		});
		fetchMock.mockResolvedValue(jsonResponse(body));
		const cfg = await getConfig();
		expect(sent()).toMatchObject({ url: '/api/m/telegram/config', method: 'GET' });
		expect(cfg.enabled).toBe(true);
		expect(cfg.scenario).toBe('dual');
		expect(cfg.directPort).toBe(8443);
		expect(cfg.coverUpstream).toBe('http://127.0.0.1:9000');
		expect(cfg.users).toEqual([
			{ id: 'u1', remark: 'one', secretMasked: '***', enabled: true, createdAt: '' },
		]);
		expect(cfg.endpoints).toHaveLength(1);
		expect(cfg.endpoints[0].preset).toBe('static_ip');
		const serialized = JSON.stringify(cfg);
		expect(serialized).not.toContain('raw-secret');
		expect(serialized).not.toContain('endpoint-secret');
		expect(cfg).not.toHaveProperty('secret');
	});

	it('getConfig rejects non-object success body', async () => {
		fetchMock.mockResolvedValue(jsonResponse([]));
		await expect(getConfig()).rejects.toMatchObject({ code: 'invalid_response' });
	});

	it('putConfig sends PUT JSON patch and normalizes the response', async () => {
		fetchMock.mockResolvedValue(jsonResponse(configBody({ scenario: 'cdn_http' })));
		const cfg = await putConfig({ scenario: 'cdn_http', directPort: 8444 });
		expect(sent()).toMatchObject({
			url: '/api/m/telegram/config',
			method: 'PUT',
			headers: { 'Content-Type': 'application/json' },
			body: { scenario: 'cdn_http', directPort: 8444 },
		});
		expect(cfg.scenario).toBe('cdn_http');
	});

	it('putConfig maps validation errors', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse({ code: 'telegram.port_conflict', message: 'port is busy' }, 400),
		);
		await expect(putConfig({ directPort: 8443 })).rejects.toMatchObject({
			code: 'telegram.port_conflict',
			message: 'port is busy',
			status: 400,
		});
	});

	it('getUsers strips extra fields and requires an array', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse([{ id: 'u1', remark: 'one', secretMasked: '***', enabled: true, createdAt: '', secret: 'hidden' }]),
		);
		expect(await getUsers()).toEqual([
			{ id: 'u1', remark: 'one', secretMasked: '***', enabled: true, createdAt: '' },
		]);
		fetchMock.mockResolvedValue(jsonResponse({}));
		await expect(getUsers()).rejects.toMatchObject({ code: 'invalid_response' });
	});

	it('postAction sends action JSON and normalizes status', async () => {
		fetchMock.mockResolvedValue(jsonResponse(stateBody().status));
		const status = await postAction({ action: 'check_upstreams' });
		expect(sent()).toMatchObject({
			url: '/api/m/telegram/action',
			method: 'POST',
			body: { action: 'check_upstreams' },
		});
		expect(status.running).toBe(true);
		expect(status.stats.tproxy.sessionsLive).toBe(1);
	});

	it('resetTelegram posts empty object and maps result', async () => {
		fetchMock.mockResolvedValue(jsonResponse({ server: 'telegram', reset: true, warnings: [], secret: 'x' }));
		const result = await resetTelegram();
		expect(sent()).toMatchObject({
			url: '/api/m/telegram/reset',
			method: 'POST',
			body: {},
		});
		expect(result).toEqual({ server: 'telegram', reset: true, warnings: [] });
	});

	it('revealUser sends userId in body, never in URL, and drops foreign fields', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse({
				userId: 'u1',
				userRemark: 'one',
				directHost: '127.0.0.1',
				directPort: 8443,
				tlsDomain: 'example.com',
				tgUrl: 'tg://proxy?server=127.0.0.1&port=8443&secret=SYNTH-DEMO-VAL',
				tmeUrl: 'https://t.me/proxy?server=127.0.0.1&port=8443&secret=SYNTH-DEMO-VAL',
				bridgeUrl: '',
				mtproxySecret: 'ddSYNTH-DEMO-VAL',
				mtproxyUrl: 'tg://proxy?server=127.0.0.1&port=443&secret=ddSYNTH-DEMO-VAL',
				mtproxyTmeUrl: '',
				webProxies: [],
				secret: 'raw-secret',
				rawConfig: { secret: 'raw-secret' },
			}),
		);
		const data = await revealUser('u1');
		const req = sent();
		expect(req.url).toBe('/api/m/telegram/reveal');
		expect(req.url).not.toContain('u1');
		expect(req.method).toBe('POST');
		expect(req.body).toEqual({ userId: 'u1' });
		expect(data.tgUrl).toContain('SYNTH-DEMO-VAL');
		expect(data).not.toHaveProperty('secret');
		expect(data).not.toHaveProperty('rawConfig');
	});

	it('getLimits normalizes limits', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse({
				totalRamMb: 256,
				lowRam: true,
				webEnabled: true,
				endpoints: [
					{
						endpointId: 'ep-1',
						configFile: 'config.json',
						profilesFile: 'profiles.json',
						publicHostname: 'a.example',
						listen: '127.0.0.1:8084',
						adminListen: '127.0.0.1:8086',
						profiles: [{ name: 'p', backend: '127.0.0.1:2398', carrierMode: 'https', secretLenBytes: 16, secret: 'x' }],
					},
				],
			}),
		);
		const limits = await getLimits();
		expect(limits.lowRam).toBe(true);
		expect(limits.totalRamMb).toBe(256);
		expect(limits.endpoints[0].profiles[0]).toEqual({
			name: 'p',
			backend: '127.0.0.1:2398',
			carrierMode: 'https',
			secretLenBytes: 16,
		});
	});

	describe('getEngines', () => {
		it('uses GET /engines, accepts only mtproto and sanitizes info and errors', async () => {
			fetchMock.mockResolvedValue(
				jsonResponse({
					mtproto: {
						available: true,
						running: true,
						busy: false,
						saved: false,
						enabled: false,
						info: {
							direct: '127.0.0.1:8443',
							raw: '192.0.2.1:8443',
							config: { secret: 'x' },
							secret: 'hidden',
						},
						error: 'arbitrary secret failure',
					},
					other: {
						available: true,
						running: true,
						saved: false,
						enabled: false,
						info: { secret: 'hidden', direct: '127.0.0.1:9999' },
						error: 'arbitrary secret failure',
					},
					__proto__bad: { available: true },
				}),
			);
			const engines = await getEngines();
			expect(sent()).toMatchObject({ url: '/api/m/telegram/engines', method: 'GET' });
			expect(Object.keys(engines)).toEqual(['mtproto']);
			expect(engines).not.toHaveProperty('other');
			expect(engines).not.toHaveProperty('__proto__bad');
			expect(engines.mtproto).toEqual({
				available: true,
				running: true,
				busy: false,
				saved: false,
				enabled: false,
				info: { direct: '127.0.0.1:8443', raw: null },
				error: 'engine_error',
			});
			const serialized = JSON.stringify(engines);
			expect(serialized).not.toContain('hidden');
			expect(serialized).not.toContain('arbitrary secret failure');
			expect(serialized).not.toContain('192.0.2.1');
			expect(serialized).not.toContain('127.0.0.1:9999');
		});

		it('ignores foreign kinds when mtproto is absent', async () => {
			fetchMock.mockResolvedValue(
				jsonResponse({
					vless: { available: true, running: true, saved: true, enabled: true },
					__proto__bad: { available: true },
				}),
			);
			expect(await getEngines()).toEqual({});
		});

		it('keeps known awgm-mtproto engine error codes and accepts 0.0.0.0 for direct only (B38)', async () => {
			for (const code of [
				'absent',
				'engine_unavailable',
				'invalid_config',
				'invalid_listen',
				'invalid_port',
				'port_conflict',
				'no_active_secret',
				'invalid_user',
				'invalid_secret',
				'bind_direct_failed',
				'bind_raw_failed',
				'direct_listener_failed',
				'raw_listener_failed',
				'start_failed',
				'start_timeout',
				'engine_rejected',
				'cancelled',
				'already_running',
				'too_large',
				'store_failed',
				'error',
			]) {
				fetchMock.mockResolvedValueOnce(
					jsonResponse({
						mtproto: {
							available: true,
							running: false,
							saved: false,
							enabled: false,
							info: { direct: '0.0.0.0:8443', raw: '0.0.0.0:2398' },
							error: code,
						},
					}),
				);
				const res = await getEngines();
				expect(res.mtproto.error).toBe(code);
				expect(res.mtproto.info).toEqual({ direct: '0.0.0.0:8443', raw: null });
			}
		});

		it('does not leak arbitrary error message of failed request', async () => {
			fetchMock.mockResolvedValue(
				jsonResponse({ code: 'module_unavailable', message: 'secret failure details' }, 503),
			);
			const err = await getEngines().catch((e: unknown) => e);
			expect(err).toBeInstanceOf(ApiError);
			expect(err).toMatchObject({
				code: 'module_unavailable',
				message: m.m_telegram_engine_error_engines(),
				status: 503,
			});
		});

		it('rejects non-object and invalid-JSON 200 bodies', async () => {
			fetchMock.mockResolvedValueOnce(jsonResponse([]));
			await expect(getEngines()).rejects.toMatchObject({ code: 'invalid_response' });
			fetchMock.mockResolvedValueOnce(new Response('<html>', { status: 200 }));
			await expect(getEngines()).rejects.toMatchObject({ code: 'invalid_response' });
		});
	});

	describe('empty installation payloads', () => {
		it('normalizes actual default responses with omitted optional fields', async () => {
			fetchMock
				.mockResolvedValueOnce(
					jsonResponse({
						schema: 1,
						enabled: false,
						scenario: 'dual',
						listenPort: 8085,
						adminPort: 8086,
						publicHostname: '',
						directHost: '',
						directPort: 8443,
						secretMasked: '',
						backend: '127.0.0.1:2398',
						carrierMode: 'websocket',
						upstreamDevice: '',
						tlsDomain: 'example.com',
						legacyActive: false,
						legacySecretMasked: '',
					}),
				)
				.mockResolvedValueOnce(
					jsonResponse({
						module: 'telegram',
						ready: true,
						status: {
							running: false,
							scenario: 'dual',
							port: 8085,
							directOnline: false,
							rawOnline: false,
							webProxyOnline: false,
							backendOnline: false,
							upstreamStatus: 'ok',
							carrierMode: 'websocket',
							publicHost: '',
							directHost: '',
							directPort: 8443,
							tlsDomain: 'example.com',
							secretMasked: '',
							legacySecretMasked: '',
							legacyActive: false,
							legacyExpiredPendingReconcile: false,
							stats: {
								mtproto: { connectedCount: 0 },
								tproxy: {
									sessionsLive: 0,
									streamsLive: 0,
									backendDialsInFlight: 0,
									pendingBytes: 0,
									pendingItems: 0,
									sessionsCreatedTotal: 0,
									sessionsClosedTotal: 0,
									streamsOpenedTotal: 0,
									streamsRejectedTotal: 0,
									backendDialFailuresTotal: 0,
									bytesUpTotal: 0,
									bytesDownTotal: 0,
									limitHitsTotal: 0,
								},
							},
						},
						transport: {
							webTproxy: 'stopped',
							directMtproto: 'not_implemented',
							rawMtproto: 'not_implemented',
							hostNetwork: 'untouched',
						},
						listeners: [],
						runtimeError: null,
						tproxyGeneration: 0,
					}),
				)
				.mockResolvedValueOnce(jsonResponse([]))
				.mockResolvedValueOnce(
					jsonResponse({ totalRamMb: 0, lowRam: false, webEnabled: false, endpoints: [] }),
				)
				.mockResolvedValueOnce(
					jsonResponse({ mtproto: { available: false, saved: false, enabled: false } }),
				);

			const cfg = await getConfig();
			expect(cfg.enabled).toBe(false);
			expect(cfg.directHost).toBe('');
			expect(cfg.networkPreset).toBeUndefined();
			expect(cfg.legacyExpiresAt).toBeUndefined();
			expect(cfg.upstreams).toEqual([]);
			expect(cfg.endpoints).toEqual([]);
			expect(cfg.users).toEqual([]);

			const state = await getState();
			expect(state.ready).toBe(true);
			expect(state.status.running).toBe(false);
			expect(state.status.backendAddr).toBe('');
			expect(state.status.webProxies).toEqual([]);
			expect(state.status.users).toEqual([]);
			expect(state.status.stats.tproxy.sessionsLive).toBe(0);
			expect(state.status.stats.mtproto.connectedCount).toBe(0);
			expect(state.listeners).toEqual([]);
			expect(state.runtimeError).toBeNull();

			expect(await getUsers()).toEqual([]);

			const limits = await getLimits();
			expect(limits).toEqual({ totalRamMb: 0, lowRam: false, webEnabled: false, endpoints: [] });

			const engines = await getEngines();
			expect(engines).toEqual({
				mtproto: {
					available: false,
					running: false,
					busy: false,
					info: null,
					saved: false,
					enabled: false,
					error: null,
				},
			});
		});
	});
});
