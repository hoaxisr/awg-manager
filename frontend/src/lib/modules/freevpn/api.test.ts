// @vitest-environment node
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
	FreevpnApiError,
	applyTunnel,
	defaultAwgParams,
	deleteWarpAccount,
	exportWarpConf,
	getState,
	getStatus,
	getTargets,
	importWarpAccount,
	registerWarpAccount,
	saveConfig,
	setWarpAddress,
	setWarpLicense,
	type AwgParams,
} from './api';

const fetchMock = vi.fn();

beforeEach(() => {
	vi.stubGlobal('fetch', fetchMock);
});

afterEach(() => {
	fetchMock.mockReset();
	vi.unstubAllGlobals();
});

function jsonResponse(body: unknown, status = 200): Response {
	return new Response(JSON.stringify(body), {
		status,
		headers: { 'Content-Type': 'application/json' },
	});
}

describe('freevpn WARP API client', () => {
	it('getStatus reads bare JSON and validates shape', async () => {
		fetchMock.mockResolvedValueOnce(jsonResponse({ module: 'freevpn', ready: true }));
		await expect(getStatus()).resolves.toEqual({ module: 'freevpn', ready: true });
		expect(fetchMock).toHaveBeenCalledWith('/api/m/freevpn/status');
	});

	it('getState parses WARP-only state with imported account token and tunnelAccounts', async () => {
		fetchMock.mockResolvedValueOnce(
			jsonResponse({
				account: {
					id: 'acc-1',
					publicKey: 'pub-1',
					peerPublicKey: 'peer-1',
					addressV4: '172.16.0.2',
					warpPlus: false,
					licenseUnverified: false,
					hasToken: true,
					imported: true,
					createdAtUnix: 1700000000,
					tokenOrigin: 'official',
				},
				tunnelAccounts: [
					{
						tunnelMode: 'kernel',
						tunnelId: 't-1',
						account: {
							id: 'acc-1',
							publicKey: 'pub-1',
							addressV4: '172.16.0.2',
							hasToken: true,
							imported: true,
							createdAtUnix: 1700000000,
							tokenOrigin: 'official',
						},
					},
				],
				config: {
					autoRename: true,
					awg: { ...defaultAwgParams(), signatureProfile: 'custom', i1: '<b 0x01>' },
				},
				owned: ['t-1'],
				pendingOps: [],
				fetchAvailable: true,
				ready: true,
			}),
		);
		const st = await getState();
		expect(st.account?.imported).toBe(true);
		expect(st.account?.hasToken).toBe(true);
		expect(st.config.awg.signatureProfile).toBe('custom');
		expect(st.config.awg.i1).toBe('<b 0x01>');
		expect(st.tunnelAccounts).toHaveLength(1);
		expect(st.fetchAvailable).toBe(true);
	});

	it('getTargets reads targets, obfuscationSources and usedIpv4', async () => {
		fetchMock.mockResolvedValueOnce(
			jsonResponse({
				targets: [
					{
						mode: 'kernel',
						id: 't-1',
						name: 'WARP',
						iface: 'OpkgTun3',
						endpoint: '162.159.192.1:2408',
						addressV4: '172.16.0.2',
						isWarp: true,
						owned: true,
						running: true,
						protected: false,
						protectReason: '',
					},
				],
				obfuscationSources: [],
				usedIpv4: ['172.16.0.2'],
			}),
		);
		const res = await getTargets();
		expect(res.targets).toHaveLength(1);
		expect(res.targets[0].owned).toBe(true);
		expect(res.usedIpv4).toEqual(['172.16.0.2']);
	});

	it('saveConfig sends ONLY the patched fields (partial update, item #4)', async () => {
		fetchMock.mockResolvedValueOnce(
			jsonResponse({
				autoRename: false,
				awg: defaultAwgParams(),
			}),
		);
		const updated = await saveConfig({ autoRename: false });
		expect(updated.autoRename).toBe(false);
		const [, init] = fetchMock.mock.calls[0] as [string, RequestInit];
		expect(JSON.parse(String(init.body))).toEqual({ autoRename: false });
	});

	it('saveConfig sends only clean AwgParams fields without legacy domain presets', async () => {
		const awg: AwgParams = { ...defaultAwgParams(), signatureProfile: 'custom', i1: '<b 0xaa>', jc: 6 };
		fetchMock.mockResolvedValueOnce(jsonResponse({ autoRename: true, awg }));
		await saveConfig({ awg });
		const [, init] = fetchMock.mock.calls[0] as [string, RequestInit];
		const sent = JSON.parse(String(init.body)) as Record<string, unknown>;
		expect(Object.keys(sent)).toEqual(['awg']);
		const sentAwg = sent.awg as Record<string, unknown>;
		expect(sentAwg.signatureProfile).toBe('custom');
		expect('signatureHostPreset' in sentAwg).toBe(false);
		expect('signatureDomain' in sentAwg).toBe(false);
		expect('generatedDomain' in sentAwg).toBe(false);
	});

	it('account actions post expected payloads and accept imported token accounts', async () => {
		const acct = {
			id: 'acc-2',
			publicKey: 'pub-2',
			addressV4: '172.16.0.5',
			warpPlus: true,
			licenseUnverified: false,
			hasToken: true,
			imported: true,
			createdAtUnix: 1700000100,
			tokenOrigin: 'official',
		};
		fetchMock
			.mockResolvedValueOnce(jsonResponse(acct))
			.mockResolvedValueOnce(jsonResponse(acct))
			.mockResolvedValueOnce(jsonResponse(acct))
			.mockResolvedValueOnce(jsonResponse(acct))
			.mockResolvedValueOnce(jsonResponse({ deleted: true }));

		await registerWarpAccount({ force: true, relayUrl: 'https://relay.example' });
		await importWarpAccount('{"id":"acc-2","token":"t"}');
		await setWarpLicense('11111111-22222222-33333333');
		await setWarpAddress('172.16.0.5');
		await deleteWarpAccount();

		expect(fetchMock.mock.calls.map((c) => c[0])).toEqual([
			'/api/m/freevpn/account/register',
			'/api/m/freevpn/account/import',
			'/api/m/freevpn/account/license',
			'/api/m/freevpn/account/address',
			'/api/m/freevpn/account/delete',
		]);
		expect(JSON.parse(String((fetchMock.mock.calls[0][1] as RequestInit).body))).toEqual({
			force: true,
			relayUrl: 'https://relay.example',
		});
	});

	it('applyTunnel omits removed provider/autopilot/filters fields', async () => {
		fetchMock.mockResolvedValueOnce(
			jsonResponse({
				tunnelId: 't-9',
				name: 'WARP',
				endpoint: '162.159.192.1:2408',
				accountReused: false,
				warnings: ['device_limit'],
			}),
		);
		const res = await applyTunnel({
			action: 'create',
			endpoint: '162.159.192.1:2408',
			mode: 'kernel',
			name: 'WARP',
			addressV4: '172.16.0.2',
			protocol: 'awg',
		});
		expect(res.tunnelId).toBe('t-9');
		expect(res.warnings).toEqual(['device_limit']);
		const sent = JSON.parse(String((fetchMock.mock.calls[0][1] as RequestInit).body)) as Record<string, unknown>;
		expect('provider' in sent).toBe(false);
		expect('enableAutopilot' in sent).toBe(false);
		expect('filters' in sent).toBe(false);
	});

	it('exportWarpConf returns filename and content', async () => {
		fetchMock.mockResolvedValueOnce(jsonResponse({ filename: 'warp.conf', content: '[Interface]\n' }));
		const out = await exportWarpConf({ endpoint: '162.159.192.1:2408', protocol: 'awg', mtu: 1280 });
		expect(out).toEqual({ filename: 'warp.conf', content: '[Interface]\n' });
	});

	it('preserves server code, message and status on error responses', async () => {
		fetchMock.mockResolvedValueOnce(
			jsonResponse(
				{ code: 'freevpn.upstream_error', message: 'TLS handshake failed: connection reset by peer' },
				502,
			),
		);
		await expect(registerWarpAccount()).rejects.toMatchObject({
			name: 'FreevpnApiError',
			code: 'freevpn.upstream_error',
			message: 'TLS handshake failed: connection reset by peer',
			status: 502,
		});
	});

	it('rejects incomplete route pair before fetch', async () => {
		await expect(registerWarpAccount({ ifname: 'wg0' })).rejects.toBeInstanceOf(FreevpnApiError);
		expect(fetchMock).not.toHaveBeenCalled();
	});
});
