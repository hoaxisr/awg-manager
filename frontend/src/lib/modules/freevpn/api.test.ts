import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
	applyFindJunk,
	applyTunnel,
	clearHistory,
	connectProton,
	defaultAwgParams,
	defaultConfig,
	deleteProton,
	deleteWarpAccount,
	emptyFindJunkStatus,
	emptyScanStatus,
	exportWarpConf,
	getState,
	getStatus,
	getTargets,
	importProton,
	importWarpAccount,
	refreshProton,
	registerWarpAccount,
	resetStats,
	saveConfig,
	setWarpAddress,
	setWarpLicense,
	startFindJunk,
	startScan,
	stopFindJunk,
	stopScan,
	FreevpnApiError,
	type AwgParams,
	type Filters,
	type FreeVpnConfig,
} from './api';

vi.mock('$lib/i18n', () => {
	const target: Record<string, () => string> = {};
	const m = new Proxy(target, { get: (_target, prop) => () => String(prop) });
	return { m };
});

const fetchMock = vi.fn();

beforeEach(() => {
	vi.stubGlobal('fetch', fetchMock);
});

afterEach(() => {
	fetchMock.mockReset();
	vi.unstubAllGlobals();
});

function jsonResponse(body: unknown, status = 200): Response {
	return new Response(JSON.stringify(body), { status });
}

function lastFetch(): { url: string; init: RequestInit } {
	const call = fetchMock.mock.calls[fetchMock.mock.calls.length - 1];
	const init: RequestInit = call[1];
	return { url: String(call[0]), init };
}

const SAMPLE_AWG: AwgParams = {
	signatureProfile: 'quic_initial',
	signatureHostPreset: 'cdn',
	signatureDomain: '',
	generatedDomain: 'example.test',
	jc: 4,
	jmin: 40,
	jmax: 70,
	i1: 'packet-1',
	i2: '',
	i3: '',
	i4: '',
	i5: '',
	timingJitter: true,
	contentPadding: '10-20',
	randomTrailers: false,
	disableCookies: true,
};

const SAMPLE_FILTERS: Filters = {
	protocol: 'awg',
	excludeColos: ['DME', 'LED'],
	allowedCountries: ['NL'],
	maxRttMs: 250,
	requireTelegram: false,
	maxCandidates: 0,
	ports: [2408],
	adaptive: true,
	searchSeconds: 30,
};

const SAMPLE_CONFIG: FreeVpnConfig = {
	profileMode: 'single',
	activeProfileId: 'p1',
	scanInterface: '',
	autoRename: true,
	profiles: [
		{
			id: 'p1',
			name: 'Main',
			enabled: true,
			targetMode: 'kernel',
			targetId: 't-1',
			filters: SAMPLE_FILTERS,
			provider: 'warp',
		},
	],
	awg: SAMPLE_AWG,
};

describe('freevpn api', () => {
	it('getStatus returns bare status body', async () => {
		fetchMock.mockResolvedValue(jsonResponse({ module: 'freevpn', ready: true }));
		expect(await getStatus()).toEqual({ module: 'freevpn', ready: true });
		expect(fetchMock).toHaveBeenCalledTimes(1);
		expect(fetchMock.mock.calls[0][0]).toBe('/api/m/freevpn/status');
	});

	it('getStatus keeps only contract fields', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse({ module: 'freevpn', ready: false, secret: 'top-secret' }),
		);
		const status = await getStatus();
		expect(status).toEqual({ module: 'freevpn', ready: false });
		expect(status).not.toHaveProperty('secret');
	});

	it('invalid success body maps to invalid_response', async () => {
		fetchMock
			.mockResolvedValueOnce(jsonResponse({ module: 'freevpn', ready: 'yes' }))
			.mockResolvedValueOnce(new Response('<html>', { status: 200 }));
		for (let i = 0; i < 2; i++) {
			const err = await getStatus().catch((e: unknown) => e);
			expect(err).toBeInstanceOf(FreevpnApiError);
			expect(err).toMatchObject({ code: 'invalid_response', status: 200 });
		}
	});

	it('error maps code and status', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse({ code: 'module_unavailable', message: 'module not ready' }, 503),
		);
		const err = await getStatus().catch((e: unknown) => e);
		expect(err).toBeInstanceOf(FreevpnApiError);
		expect(err).toMatchObject({ code: 'module_unavailable', message: 'module not ready', status: 503 });
	});

	it('non-JSON error body maps to unknown code with statusText', async () => {
		fetchMock.mockResolvedValue(new Response('<html>', { status: 502, statusText: 'Bad Gateway' }));
		const err = await getStatus().catch((e: unknown) => e);
		expect(err).toBeInstanceOf(FreevpnApiError);
		expect(err).toMatchObject({ code: 'unknown', message: 'Bad Gateway', status: 502 });
	});

	it('rejects a response from another module', async () => {
		fetchMock.mockResolvedValue(jsonResponse({ module: 'hello', ready: true }));
		await expect(getStatus()).rejects.toMatchObject({ code: 'invalid_response' });
	});
});

describe('freevpn state, WARP and Proton account api', () => {
	it('getState parses WARP/Proton state, preserves unknown tokenOrigin and strips secrets', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse({
				account: {
					id: 'acc-1',
					publicKey: 'pub-1',
					addressV4: '172.16.0.2',
					accountType: 'free',
					warpPlus: false,
					licenseUnverified: true,
					hasToken: true,
					imported: false,
					tokenOrigin: 'unknown',
					createdAtUnix: 1700000000,
					privateKey: 'LEAK-PRIV',
					token: 'LEAK-TOKEN',
				},
				proton: {
					source: 'free',
					publicKey: 'p-pub',
					servers: [
						{
							name: 'NL-1',
							country: 'NL',
							city: 'Amsterdam',
							load: 12,
							endpoint: '198.51.100.1:51820',
							publicKey: 'LEAK-SERVER-KEY',
							pingMs: 42,
						},
						{ name: 'JP-1', country: 'JP', endpoint: '198.51.100.2:51820' },
					],
					certExpiresUnix: 1800000000,
					certRefreshUnix: 1790000000,
					serversAtUnix: 1700000000,
					hasSession: true,
					accessToken: 'LEAK-PROTON',
					secrets: { privateKey: 'LEAK-PRIV' },
				},
				owned: ['t-aaaaaa'],
				pendingOps: [{ targetId: 't-aaaaaa', secret: 'LEAK-PENDING' }],
				scannerAvailable: false,
				fetchAvailable: true,
				ready: true,
			}),
		);
		const st = await getState();
		expect(st.account).toEqual({
			id: 'acc-1',
			publicKey: 'pub-1',
			addressV4: '172.16.0.2',
			accountType: 'free',
			warpPlus: false,
			licenseUnverified: true,
			hasToken: true,
			imported: false,
			tokenOrigin: 'unknown',
			createdAtUnix: 1700000000,
		});
		expect(st.proton).toEqual({
			source: 'free',
			publicKey: 'p-pub',
			serverCount: 2,
			certExpiresUnix: 1800000000,
			certRefreshUnix: 1790000000,
			serversAtUnix: 1700000000,
			hasSession: true,
			servers: [
				{
					name: 'NL-1',
					country: 'NL',
					city: 'Amsterdam',
					load: 12,
					endpoint: '198.51.100.1:51820',
					pingMs: 42,
				},
				{
					name: 'JP-1',
					country: 'JP',
					city: '',
					load: 0,
					endpoint: '198.51.100.2:51820',
					pingMs: 0,
				},
			],
		});
		expect(st.ownedCount).toBe(1);
		expect(st.pendingOpsCount).toBe(1);
		expect(st.config).toEqual(defaultConfig());
		expect(st.history).toEqual([]);
		expect(st.stats).toEqual({});
		expect(st.fetchAvailable).toBe(true);
		expect(JSON.stringify(st)).not.toContain('LEAK-');
	});

	it('getState parses config, history and safe statistics', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse({
				account: null,
				proton: null,
				owned: [],
				pendingOps: [],
				config: {
					...SAMPLE_CONFIG,
					secret: 'LEAK-CONFIG',
				},
				history: [
					{
						atUnix: 1700000100,
						profileId: 'p1',
						profileName: 'Main',
						targetMode: 'kernel',
						targetId: 't-1',
						reason: 'manual_swap',
						oldEndpoint: '198.51.100.1:2408',
						newEndpoint: '198.51.100.2:2408',
						colo: 'LED',
						loc: 'RU',
						pingMs: 42,
						ok: true,
						error: 'LEAK-ERROR',
						secret: 'LEAK-HISTORY',
					},
				],
				stats: {
					p1: {
						profileId: 'p1',
						startedAtUnix: 1700000000,
						endpointSinceUnix: 1700000050,
						currentEndpoint: '198.51.100.2:2408',
						checksTotal: 10,
						checksOk: 9,
						checksFail: 1,
						swapsOk: 2,
						swapsFail: 1,
						downtimeSecsTotal: 30,
						minLatencyMs: 20,
						maxLatencyMs: 120,
						avgLatencyMs: 45,
						colos: { LED: 5, DME: 2 },
						samples: [
							{ atUnix: 1700000060, ok: true, latencyMs: 40, colo: 'LED', loc: 'RU', swapped: false },
							{ atUnix: 1700000061, ok: false, reason: 'ping_fail', secret: 'LEAK-SAMPLE' },
						],
						secret: 'LEAK-STATS',
					},
				},
				scannerAvailable: false,
				fetchAvailable: false,
				ready: true,
			}),
		);
		const st = await getState();
		expect(st.config).toEqual(SAMPLE_CONFIG);
		expect(st.history).toHaveLength(1);
		expect(st.history[0]).toEqual({
			atUnix: 1700000100,
			profileId: 'p1',
			profileName: 'Main',
			targetMode: 'kernel',
			targetId: 't-1',
			reason: 'manual_swap',
			oldEndpoint: '198.51.100.1:2408',
			newEndpoint: '198.51.100.2:2408',
			colo: 'LED',
			loc: 'RU',
			pingMs: 42,
			ok: true,
		});
		expect(st.stats.p1).toMatchObject({
			profileId: 'p1',
			checksTotal: 10,
			checksOk: 9,
			checksFail: 1,
			swapsOk: 2,
			swapsFail: 1,
			minLatencyMs: 20,
			avgLatencyMs: 45,
			maxLatencyMs: 120,
			currentEndpoint: '198.51.100.2:2408',
		});
		expect(st.stats.p1.colos).toEqual({ LED: 5, DME: 2 });
		expect(st.stats.p1.samples).toHaveLength(2);
		expect(st.stats.p1.samples[1]).toMatchObject({ atUnix: 1700000061, ok: false, reason: 'ping_fail' });
		expect(JSON.stringify(st)).not.toContain('LEAK-');
	});

	it('getState rejects malformed state and non-object config', async () => {
		fetchMock.mockResolvedValueOnce(jsonResponse({ account: null, proton: null }));
		await expect(getState()).rejects.toMatchObject({ code: 'invalid_response' });
		fetchMock.mockResolvedValueOnce(
			jsonResponse({ ready: true, config: 'secret', scannerAvailable: false, fetchAvailable: true }),
		);
		await expect(getState()).rejects.toMatchObject({ code: 'invalid_response' });
		fetchMock.mockResolvedValueOnce(jsonResponse({ ready: true, config: SAMPLE_CONFIG, history: 'x' }));
		await expect(getState()).rejects.toMatchObject({ code: 'invalid_response' });
	});

	it('WARP and Proton mutations post expected JSON payloads', async () => {
		fetchMock.mockImplementation(async () =>
			jsonResponse({
				id: 'acc-2',
				publicKey: 'pub-2',
				addressV4: '172.16.0.2',
				accountType: 'free',
				warpPlus: false,
				licenseUnverified: false,
				hasToken: true,
				imported: false,
				tokenOrigin: 'official',
				createdAtUnix: 1700000001,
			}),
		);
		await registerWarpAccount({ force: true, relayUrl: ' https://relay.example/ ' });
		expect(lastFetch().url).toBe('/api/m/freevpn/account/register');
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({
			force: true,
			relayUrl: 'https://relay.example/',
		});

		await registerWarpAccount();
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({});

		await importWarpAccount('[Interface]\nPrivateKey = x');
		expect(lastFetch().url).toBe('/api/m/freevpn/account/import');
		await setWarpLicense('KEY-1');
		expect(lastFetch().url).toBe('/api/m/freevpn/account/license');
		await setWarpAddress('172.16.0.5');
		expect(lastFetch().url).toBe('/api/m/freevpn/account/address');

		fetchMock.mockResolvedValueOnce(jsonResponse({ deleted: true }));
		await deleteWarpAccount();
		expect(lastFetch().url).toBe('/api/m/freevpn/account/delete');

		fetchMock.mockImplementation(async () => jsonResponse({ source: 'free', publicKey: 'pk', servers: [], certExpiresUnix: 0 }));
		await connectProton();
		expect(lastFetch().url).toBe('/api/m/freevpn/proton/connect');
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({});
		await connectProton({ ifname: 'opkgtun0', dns: ['1.1.1.1', '2606:4700:4700::1111'] });
		expect(lastFetch().url).toBe('/api/m/freevpn/proton/connect');
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({
			ifname: 'opkgtun0',
			dns: ['1.1.1.1', '2606:4700:4700::1111'],
		});
		await importProton('[Interface]\nPrivateKey = y');
		expect(lastFetch().url).toBe('/api/m/freevpn/proton/import');
		await refreshProton();
		expect(lastFetch().url).toBe('/api/m/freevpn/proton/refresh');
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({});
		await refreshProton({ ifname: 'wg0', dns: ['10.2.0.1'] });
		expect(lastFetch().url).toBe('/api/m/freevpn/proton/refresh');
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({
			ifname: 'wg0',
			dns: ['10.2.0.1'],
		});
		fetchMock.mockResolvedValueOnce(jsonResponse({ deleted: true }));
		await deleteProton();
		expect(lastFetch().url).toBe('/api/m/freevpn/proton/delete');
	});

	it('rejects partial or invalid Proton interface/DNS route options before fetch', async () => {
		await expect(connectProton({ ifname: 'opkgtun0' })).rejects.toMatchObject({ code: 'invalid_input' });
		await expect(connectProton({ dns: ['1.1.1.1'] })).rejects.toMatchObject({ code: 'invalid_input' });
		await expect(connectProton({ ifname: '..', dns: ['1.1.1.1'] })).rejects.toMatchObject({ code: 'invalid_input' });
		await expect(connectProton({ ifname: 'wg0', dns: ['dns.google'] })).rejects.toMatchObject({
			code: 'invalid_input',
		});
		for (const badDns of ['0.0.0.0', '::', '224.0.0.1', 'ff02::1']) {
			await expect(connectProton({ ifname: 'opkgtun10', dns: [badDns] })).rejects.toMatchObject({
				code: 'invalid_input',
			});
			await expect(
				registerWarpAccount({ force: true, ifname: 'opkgtun10', dns: [badDns] }),
			).rejects.toMatchObject({ code: 'invalid_input' });
		}
		await expect(registerWarpAccount({ force: true, ifname: 'opkgtun10' })).rejects.toMatchObject({
			code: 'invalid_input',
		});
		await expect(refreshProton({ ifname: 'wg0', dns: [] })).rejects.toMatchObject({ code: 'invalid_input' });
		expect(fetchMock).not.toHaveBeenCalled();

		fetchMock.mockResolvedValueOnce(
			jsonResponse({
				id: 'warp-1',
				publicKey: 'pk',
				addressV4: '172.16.0.2/32',
				accountType: 'free',
				warpPlus: false,
				licenseUnverified: false,
				hasToken: true,
				imported: false,
				tokenOrigin: 'official',
				createdAtUnix: 1,
			}),
		);
		await registerWarpAccount({ force: true, ifname: 'opkgtun10', dns: ['1.1.1.1'] });
		expect(lastFetch().url).toBe('/api/m/freevpn/account/register');
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({
			force: true,
			ifname: 'opkgtun10',
			dns: ['1.1.1.1'],
		});

		// WARP import, license, delete and apply(create) also propagate validated route and reject partial/invalid fail-closed.
		fetchMock.mockClear();
		await expect(
			importWarpAccount('[Interface]\nPrivateKey = x', { ifname: 'opkgtun10' }),
		).rejects.toMatchObject({ code: 'invalid_input' });
		await expect(
			setWarpLicense('KEY-1', { ifname: 'opkgtun10', dns: ['0.0.0.0'] }),
		).rejects.toMatchObject({ code: 'invalid_input' });
		await expect(
			deleteWarpAccount({ ifname: 'opkgtun10', dns: ['224.0.0.1'] }),
		).rejects.toMatchObject({ code: 'invalid_input' });
		await expect(
			applyTunnel({
				action: 'create',
				provider: 'warp',
				endpoint: '198.51.100.10:2408',
				mode: 'kernel',
				ifname: 'opkgtun10',
			}),
		).rejects.toMatchObject({ code: 'invalid_input' });
		expect(fetchMock).not.toHaveBeenCalled();

		const warpOk = () =>
			jsonResponse({
				id: 'warp-2',
				publicKey: 'pk2',
				addressV4: '172.16.0.2',
				accountType: 'free',
				warpPlus: false,
				licenseUnverified: false,
				hasToken: true,
				imported: false,
				tokenOrigin: 'official',
				createdAtUnix: 2,
			});
		fetchMock.mockResolvedValueOnce(warpOk());
		await importWarpAccount('[Interface]\nPrivateKey = x', {
			ifname: 'opkgtun10',
			dns: ['1.1.1.1'],
		});
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({
			raw: '[Interface]\nPrivateKey = x',
			ifname: 'opkgtun10',
			dns: ['1.1.1.1'],
		});

		fetchMock.mockResolvedValueOnce(warpOk());
		await setWarpLicense('KEY-1', { ifname: 'opkgtun10', dns: ['1.1.1.1'] });
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({
			license: 'KEY-1',
			ifname: 'opkgtun10',
			dns: ['1.1.1.1'],
		});

		fetchMock.mockResolvedValueOnce(jsonResponse({ deleted: true }));
		await deleteWarpAccount({ ifname: 'opkgtun10', dns: ['1.1.1.1'] });
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({
			ifname: 'opkgtun10',
			dns: ['1.1.1.1'],
		});

		fetchMock.mockResolvedValueOnce(
			jsonResponse({
				tunnelId: 't-route',
				name: 'WARP',
				endpoint: '198.51.100.10:2408',
				profileId: '',
				accountReused: false,
				warnings: [],
			}),
		);
		await applyTunnel({
			action: 'create',
			provider: 'warp',
			endpoint: '198.51.100.10:2408',
			mode: 'kernel',
			ifname: 'opkgtun10',
			dns: ['1.1.1.1'],
		});
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({
			action: 'create',
			provider: 'warp',
			endpoint: '198.51.100.10:2408',
			mode: 'kernel',
			ifname: 'opkgtun10',
			dns: ['1.1.1.1'],
		});
	});

	it('account mutations reject empty import and malformed account responses', async () => {
		await expect(importWarpAccount('   ')).rejects.toMatchObject({ code: 'invalid_input' });
		await expect(importProton('')).rejects.toMatchObject({ code: 'invalid_input' });
		expect(fetchMock).not.toHaveBeenCalled();
		fetchMock.mockResolvedValueOnce(jsonResponse({ token: 'LEAK' }));
		await expect(registerWarpAccount()).rejects.toMatchObject({ code: 'invalid_response' });
		fetchMock.mockResolvedValueOnce(jsonResponse({ source: 'free', servers: 'LEAK' }));
		const proton = await connectProton();
		expect(proton.servers).toEqual([]);
		expect(proton.serverCount).toBe(0);
	});
});

describe('freevpn targets, apply, config, export and maintenance api', () => {
	it('getTargets parses safe target and obfuscation source fields', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse({
				targets: [
					{
						mode: 'kernel',
						id: 't-1',
						name: 'WARP',
						iface: 'OpkgTun0',
						endpoint: '198.51.100.10:2408',
						addressV4: '172.16.0.2',
						localPublicKey: 'LEAK-LOCAL',
						peerPublicKey: 'LEAK-PEER',
						isWarp: true,
						isProton: false,
						running: true,
						protected: false,
						secret: 'LEAK-TARGET',
					},
					{
						mode: 'native',
						id: 't-2',
						name: 'ProtonVPN',
						iface: '',
						endpoint: '198.51.100.20:51820',
						addressV4: '10.2.0.2',
						isWarp: false,
						isProton: true,
						running: false,
						protected: true,
						protectReason: 'external',
					},
				],
				obfuscationSources: [
					{
						id: 't-1',
						name: 'WARP',
						iface: 'OpkgTun0',
						mode: 'kernel',
						running: true,
						isWarp: true,
						awg: SAMPLE_AWG,
						secret: 'LEAK-AWG',
					},
				],
			}),
		);
		const data = await getTargets();
		expect(fetchMock.mock.calls[0][0]).toBe('/api/m/freevpn/targets');
		expect(data.targets).toHaveLength(2);
		expect(data.targets[0]).toEqual({
			mode: 'kernel',
			id: 't-1',
			name: 'WARP',
			iface: 'OpkgTun0',
			endpoint: '198.51.100.10:2408',
			addressV4: '172.16.0.2',
			isWarp: true,
			isProton: false,
			running: true,
			protected: false,
			protectReason: '',
		});
		expect(data.targets[1]).toMatchObject({
			mode: 'native',
			id: 't-2',
			isProton: true,
			protected: true,
			protectReason: 'external',
		});
		expect(data.obfuscationSources).toHaveLength(1);
		expect(data.obfuscationSources[0]).toEqual({
			id: 't-1',
			name: 'WARP',
			iface: 'OpkgTun0',
			mode: 'kernel',
			running: true,
			isWarp: true,
			awg: SAMPLE_AWG,
		});
		expect(JSON.stringify(data)).not.toContain('LEAK-');
	});

	it('getTargets rejects malformed responses', async () => {
		for (const body of [null, [], {}, { targets: 'x' }, { targets: [{ name: 'no-id' }] }]) {
			fetchMock.mockResolvedValueOnce(jsonResponse(body));
			await expect(getTargets()).rejects.toMatchObject({ code: 'invalid_response' });
		}
		fetchMock.mockResolvedValueOnce(new Response('<html>', { status: 200 }));
		await expect(getTargets()).rejects.toMatchObject({ code: 'invalid_response' });
	});

	it('applyTunnel posts canonical WARP create payload and parses warnings', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse({
				tunnelId: 't-new',
				name: 'WARP LED',
				endpoint: '198.51.100.10:2408',
				profileId: 'p-new',
				accountReused: true,
				warnings: ['device_limit', 'unknown_code', 'unverified'],
				secret: 'LEAK',
			}),
		);
		const res = await applyTunnel({
			action: 'create',
			provider: 'warp',
			endpoint: ' 198.51.100.10:2408 ',
			mode: 'native',
			colo: ' led ',
			name: ' WARP ',
			addressV4: '172.16.0.9',
			protocol: 'awg',
			awg: SAMPLE_AWG,
			enableAutopilot: true,
			filters: SAMPLE_FILTERS,
			reuseAccount: true,
		});
		expect(lastFetch().url).toBe('/api/m/freevpn/apply');
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({
			action: 'create',
			provider: 'warp',
			endpoint: '198.51.100.10:2408',
			mode: 'native',
			colo: 'LED',
			name: 'WARP',
			addressV4: '172.16.0.9',
			protocol: 'awg',
			awg: SAMPLE_AWG,
			enableAutopilot: true,
			filters: SAMPLE_FILTERS,
			reuseAccount: true,
		});
		expect(res).toEqual({
			tunnelId: 't-new',
			name: 'WARP LED',
			endpoint: '198.51.100.10:2408',
			profileId: 'p-new',
			accountReused: true,
			warnings: ['device_limit', 'unverified'],
		});
		expect(JSON.stringify(res)).not.toContain('LEAK');
	});

	it('applyTunnel posts minimal Proton create/swap payloads', async () => {
		fetchMock.mockImplementation(async () =>
			jsonResponse({
				tunnelId: 't-proton',
				name: 'ProtonVPN',
				endpoint: '198.51.100.20:51820',
				profileId: '',
				accountReused: false,
				warnings: [],
			}),
		);
		await applyTunnel({
			action: 'create',
			provider: 'proton',
			endpoint: '198.51.100.20:51820',
			mode: 'native',
			enableAutopilot: true,
			colo: 'LED',
			addressV4: '172.16.0.9',
			reuseAccount: true,
		});
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({
			action: 'create',
			provider: 'proton',
			endpoint: '198.51.100.20:51820',
			mode: 'native',
			enableAutopilot: true,
		});

		await applyTunnel({
			action: 'swap',
			provider: 'proton',
			endpoint: '198.51.100.21:51820',
			mode: 'kernel',
			targetId: ' t-9 ',
			enableAutopilot: false,
		});
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({
			action: 'swap',
			provider: 'proton',
			endpoint: '198.51.100.21:51820',
			mode: 'kernel',
			targetId: 't-9',
		});
	});

	it('applyTunnel rejects invalid requests and malformed results before/after fetch', async () => {
		const invalid = [
			{ action: 'delete', provider: 'warp', endpoint: '198.51.100.1:2408', mode: 'kernel' },
			{ action: 'create', provider: 'other', endpoint: '198.51.100.1:2408', mode: 'kernel' },
			{ action: 'create', provider: 'warp', endpoint: '', mode: 'kernel' },
			{ action: 'create', provider: 'warp', endpoint: '198.51.100.1:2408', mode: 'system' },
			{ action: 'create', provider: 'warp', endpoint: '198.51.100.1:2408', mode: 'kernel', colo: 'bad colo' },
			{ action: 'create', provider: 'warp', endpoint: '198.51.100.1:2408', mode: 'kernel', protocol: 'h3' },
			{ action: 'swap', provider: 'warp', endpoint: '198.51.100.1:2408', mode: 'kernel' },
		];
		for (const req of invalid) {
			await expect(
				applyTunnel(req as Parameters<typeof applyTunnel>[0]),
			).rejects.toMatchObject({ code: 'invalid_input' });
		}
		expect(fetchMock).not.toHaveBeenCalled();
		fetchMock.mockResolvedValueOnce(jsonResponse({ name: 'no-id' }));
		await expect(
			applyTunnel({ action: 'create', provider: 'warp', endpoint: '198.51.100.1:2408', mode: 'kernel' }),
		).rejects.toMatchObject({ code: 'invalid_response' });
	});

	it('saveConfig posts explicit typed payload and parses saved config', async () => {
		fetchMock.mockResolvedValue(jsonResponse(SAMPLE_CONFIG));
		const withSecret: FreeVpnConfig & { secret: string } = { ...SAMPLE_CONFIG, secret: 'LEAK' };
		const saved = await saveConfig(withSecret);
		expect(lastFetch().url).toBe('/api/m/freevpn/config');
		expect(JSON.parse(String(lastFetch().init.body))).toEqual(SAMPLE_CONFIG);
		expect(saved).toEqual(SAMPLE_CONFIG);
		fetchMock.mockResolvedValueOnce(jsonResponse({ bad: true }));
		await expect(saveConfig(SAMPLE_CONFIG)).rejects.toMatchObject({ code: 'invalid_response' });
	});

	it('saveConfig rejects non-object profiles without fetching', async () => {
		const bad = { ...SAMPLE_CONFIG, profiles: null } as unknown as FreeVpnConfig;
		await expect(saveConfig(bad)).rejects.toMatchObject({ code: 'invalid_input' });
		expect(fetchMock).not.toHaveBeenCalled();
	});

	it('saveConfig and getState persist and validate warpApiRoute fail-closed', async () => {
		const withRoute: FreeVpnConfig = {
			...SAMPLE_CONFIG,
			warpApiRoute: { ifname: 'opkgtun10', dns: ['1.1.1.1'] },
		};
		fetchMock.mockResolvedValueOnce(jsonResponse(withRoute));
		const saved = await saveConfig(withRoute);
		expect(JSON.parse(String(lastFetch().init.body))).toEqual(withRoute);
		expect(saved.warpApiRoute).toEqual({ ifname: 'opkgtun10', dns: ['1.1.1.1'] });

		fetchMock.mockClear();
		const badRoute: FreeVpnConfig = {
			...SAMPLE_CONFIG,
			warpApiRoute: { ifname: 'opkgtun10', dns: ['0.0.0.0'] },
		};
		await expect(saveConfig(badRoute)).rejects.toMatchObject({ code: 'invalid_input' });
		expect(fetchMock).not.toHaveBeenCalled();

		fetchMock.mockResolvedValueOnce(
			jsonResponse({
				ready: true,
				config: { ...SAMPLE_CONFIG, warpApiRoute: { ifname: 'opkgtun10', dns: ['224.0.0.1'] } },
			}),
		);
		await expect(getState()).rejects.toMatchObject({ code: 'invalid_response' });
	});

	it('resetStats and clearHistory validate contract success flags', async () => {
		fetchMock.mockResolvedValueOnce(jsonResponse({ reset: true }));
		await resetStats();
		expect(lastFetch().url).toBe('/api/m/freevpn/stats/reset');
		expect(lastFetch().init.method).toBe('POST');
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({});

		fetchMock.mockResolvedValueOnce(jsonResponse({ reset: true }));
		await resetStats(' p1 ');
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({ profileId: 'p1' });

		fetchMock.mockResolvedValueOnce(jsonResponse({ reset: false }));
		await expect(resetStats()).rejects.toMatchObject({ code: 'invalid_response' });

		fetchMock.mockResolvedValueOnce(jsonResponse({ cleared: true }));
		await clearHistory();
		expect(lastFetch().url).toBe('/api/m/freevpn/history/clear');
		expect(lastFetch().init.method).toBe('POST');

		fetchMock.mockResolvedValueOnce(jsonResponse({ cleared: false }));
		await expect(clearHistory()).rejects.toMatchObject({ code: 'invalid_response' });
	});

	it('exportWarpConf posts explicit export payload and returns content only on request', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse({
				filename: 'warp-LED.conf',
				content: '[Interface]\nPrivateKey = one-time-secret\n',
				extra: 'secret',
			}),
		);
		const res = await exportWarpConf({
			endpoint: ' 198.51.100.10:2408 ',
			colo: ' led ',
			protocol: 'awg',
			mtu: 1280,
			awg: SAMPLE_AWG,
			targetId: ' t-1 ',
			mode: 'kernel',
		});
		expect(lastFetch().url).toBe('/api/m/freevpn/export');
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({
			endpoint: '198.51.100.10:2408',
			colo: 'LED',
			protocol: 'awg',
			mtu: 1280,
			awg: SAMPLE_AWG,
			targetId: 't-1',
			mode: 'kernel',
		});
		expect(res).toEqual({
			filename: 'warp-LED.conf',
			content: '[Interface]\nPrivateKey = one-time-secret\n',
		});
		expect(Object.keys(res).sort()).toEqual(['content', 'filename']);
	});

	it('exportWarpConf rejects invalid requests and malformed responses', async () => {
		const invalid = [
			{ endpoint: '' },
			{ endpoint: 'bad endpoint' },
			{ endpoint: '198.51.100.10:2408', colo: 'bad colo' },
			{ endpoint: '198.51.100.10:2408', protocol: 'h3' },
			{ endpoint: '198.51.100.10:2408', mtu: 100 },
			{ endpoint: '198.51.100.10:2408', targetId: 't-1', mode: 'system' },
		];
		for (const req of invalid) {
			await expect(
				exportWarpConf(req as Parameters<typeof exportWarpConf>[0]),
			).rejects.toMatchObject({ code: 'invalid_input' });
		}
		expect(fetchMock).not.toHaveBeenCalled();
		fetchMock.mockResolvedValueOnce(jsonResponse({ filename: 'warp.conf' }));
		await expect(exportWarpConf({ endpoint: '198.51.100.10:2408' })).rejects.toMatchObject({
			code: 'invalid_response',
		});
	});

	it('default config helpers are independent copies', () => {
		const a = defaultConfig();
		const b = defaultConfig();
		a.awg.jc = 99;
		expect(b.awg.jc).toBe(4);
		expect(defaultAwgParams().signatureProfile).toBe('quic_initial');
	});
});

describe('freevpn scanner and find-junk api', () => {
	it('getState parses scanner and find-junk status with bounded text and strips secrets', async () => {
		const longError = `  line1\n line2\t${'x'.repeat(1100)}  `;
		fetchMock.mockResolvedValue(
			jsonResponse({
				account: null,
				proton: null,
				owned: [],
				pendingOps: [],
				scannerAvailable: true,
				fetchAvailable: true,
				ready: true,
				scanner: {
					runId: 5,
					running: false,
					owner: 'manual',
					startedAtUnix: 1700000000,
					finishedAtUnix: 1700000010,
					total: 10,
					done: 10,
					hits: [
						{
							awg: SAMPLE_AWG,
							endpoint: '198.51.100.1:2408',
							handshakeMs: 12,
							pingMs: 40,
							colo: 'LED',
							loc: 'RU',
							warp: 'plus',
							tgOk: true,
							privateKey: 'LEAK-HIT',
						},
						{ endpoint: '', secret: 'LEAK-EMPTY' },
						'LEAK-ROW',
					],
					error: longError,
					aborted: true,
					elapsedMs: 1234,
					secret: 'LEAK-SCAN',
				},
				findJunk: {
					runId: 7,
					running: false,
					startedAtUnix: 1700000100,
					finishedAtUnix: 1700000200,
					i1Profile: 'random',
					hostPreset: 'custom',
					domains: 'example.com',
					scanInterface: 'eth0',
					attempt: 2,
					maxAttempts: 5,
					thresholdPct: 95,
					attempts: [
						{
							attempt: 1,
							awg: SAMPLE_AWG,
							profile: 'dns',
							domain: 'example.com',
							working: 4,
							scanned: 5,
							total: 5,
							pct: 80,
							avgPingMs: 45,
							durationMs: 2500,
							incomplete: false,
							goodEnough: false,
							secret: 'LEAK-ATTEMPT',
						},
						{
							attempt: 2,
							awg: SAMPLE_AWG,
							profile: 'quic_initial',
							working: 5,
							scanned: 5,
							total: 5,
							pct: 100,
							avgPingMs: 35,
							durationMs: 2100,
							incomplete: false,
							goodEnough: true,
						},
						'LEAK-JUNK-ROW',
					],
					best: {
						attempt: 2,
						awg: SAMPLE_AWG,
						profile: 'quic_initial',
						working: 5,
						scanned: 5,
						total: 5,
						pct: 100,
						avgPingMs: 35,
						durationMs: 2100,
						incomplete: false,
						goodEnough: true,
					},
					applied: true,
					appliedAttempt: 2,
					aborted: false,
					error: '',
					secret: 'LEAK-FJ',
				},
			}),
		);
		const st = await getState();
		expect(st.scannerAvailable).toBe(true);
		expect(st.scanner.runId).toBe(5);
		expect(st.scanner.running).toBe(false);
		expect(st.scanner.hits).toHaveLength(1);
		expect(st.scanner.hits[0]).toEqual({
			awg: SAMPLE_AWG,
			endpoint: '198.51.100.1:2408',
			handshakeMs: 12,
			pingMs: 40,
			colo: 'LED',
			loc: 'RU',
			warp: 'plus',
			tgOk: true,
		});
		expect(st.scanner.aborted).toBe(true);
		expect(st.scanner.elapsedMs).toBe(1234);
		expect(st.scanner.error.length).toBeLessThanOrEqual(1024);
		expect(st.scanner.error).not.toContain('\n');
		expect(st.scanner.error.startsWith('line1 line2')).toBe(true);
		expect(st.findJunk.runId).toBe(7);
		expect(st.findJunk.attempts).toHaveLength(2);
		expect(st.findJunk.attempts[0]).toMatchObject({
			attempt: 1,
			profile: 'dns',
			domain: 'example.com',
			working: 4,
			scanned: 5,
			total: 5,
			pct: 80,
			avgPingMs: 45,
			durationMs: 2500,
			incomplete: false,
			goodEnough: false,
		});
		expect(st.findJunk.best?.attempt).toBe(2);
		expect(st.findJunk.applied).toBe(true);
		expect(st.findJunk.appliedAttempt).toBe(2);
		expect(JSON.stringify(st)).not.toContain('LEAK');
	});

	it('getState defaults scanner/findJunk when absent and rejects malformed shapes', async () => {
		fetchMock.mockResolvedValueOnce(
			jsonResponse({ ready: true, scannerAvailable: false, fetchAvailable: false }),
		);
		const st = await getState();
		expect(st.scanner).toEqual(emptyScanStatus());
		expect(st.findJunk).toEqual(emptyFindJunkStatus());

		fetchMock.mockResolvedValueOnce(jsonResponse({ ready: true, scanner: 'LEAK' }));
		await expect(getState()).rejects.toMatchObject({ code: 'invalid_response' });
		fetchMock.mockResolvedValueOnce(jsonResponse({ ready: true, findJunk: [] }));
		await expect(getState()).rejects.toMatchObject({ code: 'invalid_response' });
	});

	it('startScan posts canonical camelCase payload and parses status', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse({
				runId: 1,
				running: true,
				owner: 'manual',
				startedAtUnix: 1700000000,
				finishedAtUnix: 0,
				total: 0,
				done: 0,
				hits: [],
				error: '',
				aborted: false,
				elapsedMs: 0,
			}),
		);
		const status = await startScan({
			filters: SAMPLE_FILTERS,
			maxHits: 20,
			maxCandidates: 100,
			timeoutMs: 1500,
			endpoints: [' 198.51.100.1:2408 '],
			ifname: ' eth0 ',
			overrideAwg: SAMPLE_AWG,
		});
		expect(lastFetch().url).toBe('/api/m/freevpn/scan/start');
		expect(lastFetch().init.method).toBe('POST');
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({
			filters: SAMPLE_FILTERS,
			maxHits: 20,
			maxCandidates: 100,
			timeoutMs: 1500,
			endpoints: ['198.51.100.1:2408'],
			ifname: 'eth0',
			overrideAwg: SAMPLE_AWG,
		});
		expect(status.running).toBe(true);
		expect(status.runId).toBe(1);
		expect(status.owner).toBe('manual');
	});

	it('startScan rejects invalid requests before fetch and malformed responses after', async () => {
		const valid = {
			filters: SAMPLE_FILTERS,
			maxHits: 20,
			maxCandidates: 0,
			timeoutMs: 1500,
			endpoints: [],
			ifname: '',
		};
		const invalid = [
			{ ...valid, maxHits: 101 },
			{ ...valid, maxCandidates: 20001 },
			{ ...valid, timeoutMs: 50 },
			{ ...valid, endpoints: ['bad endpoint'] },
			{ ...valid, ifname: 'bad/if' },
			{ ...valid, filters: { ...SAMPLE_FILTERS, protocol: 'h3' } },
			{ ...valid, filters: { ...SAMPLE_FILTERS, maxRttMs: -1 } },
		];
		for (const req of invalid) {
			await expect(
				startScan(req as unknown as Parameters<typeof startScan>[0]),
			).rejects.toMatchObject({ code: 'invalid_input' });
		}
		expect(fetchMock).not.toHaveBeenCalled();
		fetchMock.mockResolvedValueOnce(jsonResponse(null));
		await expect(startScan(valid)).rejects.toMatchObject({ code: 'invalid_response' });
	});

	it('stopScan and stopFindJunk require the stopped flag', async () => {
		fetchMock.mockResolvedValueOnce(jsonResponse({ stopped: true }));
		await stopScan();
		expect(lastFetch().url).toBe('/api/m/freevpn/scan/stop');
		expect(lastFetch().init.method).toBe('POST');
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({});
		fetchMock.mockResolvedValueOnce(jsonResponse({ stopped: true }));
		await stopFindJunk();
		expect(lastFetch().url).toBe('/api/m/freevpn/find-junk/stop');
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({});
		fetchMock.mockResolvedValueOnce(jsonResponse({ stopped: false }));
		await expect(stopScan()).rejects.toMatchObject({ code: 'invalid_response' });
		fetchMock.mockResolvedValueOnce(jsonResponse({ stopped: false }));
		await expect(stopFindJunk()).rejects.toMatchObject({ code: 'invalid_response' });
	});

	it('startFindJunk normalizes request fields, validates input and parses status', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse({
				runId: 3,
				running: true,
				startedAtUnix: 1700000000,
				finishedAtUnix: 0,
				i1Profile: 'random',
				hostPreset: 'custom',
				domains: 'example.com',
				scanInterface: 'eth0',
				attempt: 0,
				maxAttempts: 5,
				thresholdPct: 95,
				attempts: [],
				applied: false,
				appliedAttempt: 0,
				aborted: false,
				error: '',
			}),
		);
		const status = await startFindJunk({
			i1Profile: ' random ',
			hostPreset: ' custom ',
			domains: ' example.com ',
			maxAttempts: 5,
			thresholdPct: 95,
			perSubnet: 2,
			ifname: ' eth0 ',
			autoApply: true,
		});
		expect(lastFetch().url).toBe('/api/m/freevpn/find-junk/start');
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({
			i1Profile: 'random',
			hostPreset: 'custom',
			domains: 'example.com',
			maxAttempts: 5,
			thresholdPct: 95,
			perSubnet: 2,
			ifname: 'eth0',
			autoApply: true,
		});
		expect(status.running).toBe(true);
		expect(status.runId).toBe(3);
		expect(status.scanInterface).toBe('eth0');

		fetchMock.mockClear();
		const valid = {
			i1Profile: 'random',
			hostPreset: '',
			domains: '',
			maxAttempts: 10,
			thresholdPct: 95,
			perSubnet: 2,
			ifname: '',
			autoApply: false,
		};
		const invalid = [
			{ ...valid, maxAttempts: 31 },
			{ ...valid, thresholdPct: 101 },
			{ ...valid, perSubnet: 6 },
			{ ...valid, ifname: 'bad/if' },
			{ ...valid, domains: 'bad\ndomain' },
		];
		for (const req of invalid) {
			await expect(startFindJunk(req)).rejects.toMatchObject({ code: 'invalid_input' });
		}
		expect(fetchMock).not.toHaveBeenCalled();
		fetchMock.mockResolvedValueOnce(jsonResponse([]));
		await expect(startFindJunk(valid)).rejects.toMatchObject({ code: 'invalid_response' });
	});

	it('applyFindJunk posts runId/attempt/overrides and returns parsed AWG params', async () => {
		fetchMock.mockResolvedValueOnce(jsonResponse(SAMPLE_AWG));
		const first = await applyFindJunk({ runId: 7, attempt: 2 });
		expect(lastFetch().url).toBe('/api/m/freevpn/find-junk/apply');
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({ runId: 7, attempt: 2 });
		expect(first).toEqual(SAMPLE_AWG);

		fetchMock.mockResolvedValueOnce(jsonResponse(SAMPLE_AWG));
		await applyFindJunk({
			runId: 7,
			attempt: 0,
			timingJitter: false,
			contentPadding: ' 10-20 ',
			randomTrailers: true,
			disableCookies: false,
		});
		expect(JSON.parse(String(lastFetch().init.body))).toEqual({
			runId: 7,
			attempt: 0,
			timingJitter: false,
			contentPadding: '10-20',
			randomTrailers: true,
			disableCookies: false,
		});

		fetchMock.mockClear();
		await expect(applyFindJunk({ runId: -1 })).rejects.toMatchObject({ code: 'invalid_input' });
		await expect(
			applyFindJunk({ runId: 1, contentPadding: '1\n2' }),
		).rejects.toMatchObject({ code: 'invalid_input' });
		expect(fetchMock).not.toHaveBeenCalled();
		fetchMock.mockResolvedValueOnce(jsonResponse({}));
		await expect(applyFindJunk({ runId: 1 })).rejects.toMatchObject({ code: 'invalid_response' });
	});
});
