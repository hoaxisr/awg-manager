import { describe, expect, it } from 'vitest';
import {
	defaultAwgParams,
	defaultFilters,
	type AutopilotProfile,
	type FreeVpnConfig,
	type TunnelTarget,
} from './api';
import {
	awgDraftFromParams,
	buildAutopilotProfile,
	buildAwgParams,
	buildExportRequest,
	buildFilters,
	buildProtonCreateRequest,
	buildProtonRouteOptions,
	buildProtonSwapRequest,
	buildWarpCreateRequest,
	buildWarpSwapRequest,
	cloneConfig,
	defaultAwgDraft,
	defaultFiltersDraft,
	emptyProfileDraft,
	filtersDraftFromFilters,
	normalizeColoInput,
	normalizeContentPaddingInput,
	normalizeDomainListInput,
	normalizeTunnelIpv4Input,
	parseCodeListInput,
	parsePortListInput,
	profileDraftFromProfile,
	profileTargetSelectable,
	targetKey,
	withAutoRename,
	withAwg,
	withProfileEnabled,
	withProfileMode,
	withProfileRemoved,
	withProfileUpsert,
	isValidEndpoint,
} from './warpForms';

function target(over: Partial<TunnelTarget> = {}): TunnelTarget {
	return {
		mode: 'kernel',
		id: 't-warp',
		name: 'WARP',
		iface: 'OpkgTun0',
		endpoint: '198.51.100.1:2408',
		addressV4: '172.16.0.2',
		isWarp: true,
		isProton: false,
		running: true,
		protected: false,
		protectReason: '',
		...over,
	};
}

function profile(over: Partial<AutopilotProfile> = {}): AutopilotProfile {
	return {
		id: 'p1',
		name: 'Main',
		enabled: true,
		targetMode: 'kernel',
		targetId: 't-warp',
		provider: 'warp',
		filters: defaultFilters(),
		...over,
	};
}

function baseConfig(): FreeVpnConfig {
	return {
		profileMode: 'single',
		activeProfileId: 'p1',
		scanInterface: '',
		autoRename: true,
		profiles: [profile(), profile({ id: 'p2', name: 'Second', enabled: false, targetId: 't-2' })],
		awg: defaultAwgParams(),
	};
}

describe('warpForms input validation', () => {
	it('validates endpoint IP:port and IPv6 bracket forms', () => {
		expect(isValidEndpoint('198.51.100.1:2408')).toBe(true);
		expect(isValidEndpoint(' 198.51.100.1:2408 ')).toBe(true);
		expect(isValidEndpoint('[2001:db8::1]:51820')).toBe(true);
		expect(isValidEndpoint('1.2.3.4')).toBe(false);
		expect(isValidEndpoint('1.2.3.4:0')).toBe(false);
		expect(isValidEndpoint('1.2.3.4:65536')).toBe(false);
		expect(isValidEndpoint('example.com:2408')).toBe(false);
		expect(isValidEndpoint('1.2.3.4:24 08')).toBe(false);
		expect(isValidEndpoint('2001:db8::1:51820')).toBe(false);
		expect(isValidEndpoint('')).toBe(false);
	});

	it('normalizes tunnel IPv4 and rejects unusable addresses', () => {
		expect(normalizeTunnelIpv4Input('172.16.0.5')).toBe('172.16.0.5');
		expect(normalizeTunnelIpv4Input(' 172.16.0.5/32 ')).toBe('172.16.0.5');
		expect(normalizeTunnelIpv4Input('10.2.0.2/24')).toBe('10.2.0.2/24');
		expect(normalizeTunnelIpv4Input(' 172.16.0.5/0')).toBeNull();
		expect(normalizeTunnelIpv4Input(' 172.16.0.5/33')).toBeNull();
		expect(normalizeTunnelIpv4Input('0.0.0.0')).toBeNull();
		expect(normalizeTunnelIpv4Input('127.0.0.1')).toBeNull();
		expect(normalizeTunnelIpv4Input('169.254.1.1')).toBeNull();
		expect(normalizeTunnelIpv4Input('224.0.0.1')).toBeNull();
		expect(normalizeTunnelIpv4Input('255.255.255.255')).toBeNull();
		expect(normalizeTunnelIpv4Input('1.2.3.999')).toBeNull();
		expect(normalizeTunnelIpv4Input('1.2.3')).toBeNull();
		expect(normalizeTunnelIpv4Input('1.2.3.4/1/2')).toBeNull();
		expect(normalizeTunnelIpv4Input('2001:db8::1')).toBeNull();
	});

	it('normalizes colo and list inputs', () => {
		expect(normalizeColoInput(' led ')).toBe('LED');
		expect(normalizeColoInput('')).toBe('');
		expect(normalizeColoInput('bad colo')).toBeNull();
		expect(normalizeColoInput('A')).toBeNull();
		expect(normalizeColoInput('A12345678')).toBeNull();
		expect(parseCodeListInput(' dme, led; DME ')).toEqual(['DME', 'LED']);
		expect(parseCodeListInput('')).toEqual([]);
		expect(parseCodeListInput('bad-code')).toBeNull();
		expect(parsePortListInput('443, 2408 443')).toEqual([443, 2408]);
		expect(parsePortListInput('')).toEqual([]);
		expect(parsePortListInput('0')).toBeNull();
		expect(parsePortListInput('65536')).toBeNull();
		expect(parsePortListInput('abc')).toBeNull();
	});

	it('normalizes content padding and domain lists', () => {
		expect(normalizeContentPaddingInput('')).toBe('');
		expect(normalizeContentPaddingInput(' 10 ')).toBe('10');
		expect(normalizeContentPaddingInput('10-20')).toBe('10-20');
		expect(normalizeContentPaddingInput('0-65535')).toBe('0-65535');
		expect(normalizeContentPaddingInput('65536')).toBeNull();
		expect(normalizeContentPaddingInput('20-10')).toBeNull();
		expect(normalizeContentPaddingInput('1-2-3')).toBeNull();
		expect(normalizeContentPaddingInput('-1')).toBeNull();
		expect(normalizeDomainListInput('Example.COM, sub.example.org.')).toBe(
			'example.com, sub.example.org',
		);
		expect(normalizeDomainListInput('')).toBe('');
		expect(normalizeDomainListInput('localhost')).toBeNull();
		expect(normalizeDomainListInput('http://example.com')).toBeNull();
		expect(normalizeDomainListInput('1.2.3.4')).toBeNull();
		expect(normalizeDomainListInput('bad_domain.com')).toBeNull();
	});
});

describe('warpForms AWG config builder', () => {
	it('builds default AWG params and trims numeric fields', () => {
		const draft = { ...defaultAwgDraft(), jc: ' 8 ', jmin: '40', jmax: '80', contentPadding: ' 10-20 ' };
		const res = buildAwgParams(draft, defaultAwgParams());
		expect(res.ok).toBe(true);
		if (!res.ok) return;
		expect(res.value).toMatchObject({
			signatureProfile: 'quic_initial',
			signatureHostPreset: '',
			jc: 8,
			jmin: 40,
			jmax: 80,
			contentPadding: '10-20',
			generatedDomain: '',
		});
	});

	it('validates AWG numbers, padding, profiles and packets', () => {
		const base = defaultAwgDraft();
		expect(buildAwgParams({ ...base, signatureProfile: 'unknown' }, defaultAwgParams())).toEqual({
			ok: false,
			code: 'awg_signature_invalid',
		});
		expect(buildAwgParams({ ...base, jc: '129' }, defaultAwgParams())).toEqual({
			ok: false,
			code: 'awg_jc_invalid',
		});
		expect(buildAwgParams({ ...base, jc: '-1' }, defaultAwgParams())).toEqual({
			ok: false,
			code: 'awg_jc_invalid',
		});
		expect(buildAwgParams({ ...base, jmin: '1281' }, defaultAwgParams())).toEqual({
			ok: false,
			code: 'awg_jmin_invalid',
		});
		expect(buildAwgParams({ ...base, jmin: '80', jmax: '40' }, defaultAwgParams())).toEqual({
			ok: false,
			code: 'awg_jmax_invalid',
		});
		expect(buildAwgParams({ ...base, contentPadding: '20-10' }, defaultAwgParams())).toEqual({
			ok: false,
			code: 'awg_content_padding_invalid',
		});
		expect(
			buildAwgParams({ ...base, signatureProfile: 'custom', i1: '' }, defaultAwgParams()),
		).toEqual({ ok: false, code: 'awg_signature_invalid' });
		expect(
			buildAwgParams(
				{ ...base, signatureProfile: 'custom', i1: '<b 0x01>\n' },
				defaultAwgParams(),
			),
		).toEqual({ ok: false, code: 'awg_field_invalid' });
		expect(
			buildAwgParams({ ...base, signatureHostPreset: 'custom', signatureDomain: '' }, defaultAwgParams()),
		).toEqual({ ok: false, code: 'awg_signature_invalid' });
	});

	it('keeps custom packets, clears them for none and resolves custom host presets', () => {
		const custom = buildAwgParams(
			{
				...defaultAwgDraft(),
				signatureProfile: 'custom',
				signatureHostPreset: 'custom',
				signatureDomain: 'example.com',
				i1: ' <b 0x0102> ',
				i2: ' <r 8> ',
			},
			defaultAwgParams(),
		);
		expect(custom.ok).toBe(true);
		if (!custom.ok) return;
		expect(custom.value).toMatchObject({
			signatureProfile: 'custom',
			signatureHostPreset: '',
			signatureDomain: '',
			generatedDomain: '',
			i1: '<b 0x0102>',
			i2: '<r 8>',
		});
		const named = buildAwgParams(
			{
				...defaultAwgDraft(),
				signatureProfile: 'dns',
				signatureHostPreset: 'custom',
				signatureDomain: 'Example.COM, example.org',
				i1: 'ignored',
			},
			defaultAwgParams(),
		);
		expect(named.ok).toBe(true);
		if (!named.ok) return;
		expect(named.value).toMatchObject({
			signatureProfile: 'dns',
			signatureHostPreset: 'custom',
			signatureDomain: 'example.com, example.org',
			i1: '',
			i2: '',
			i3: '',
			i4: '',
			i5: '',
		});
		const none = buildAwgParams(
			{ ...defaultAwgDraft(), signatureProfile: 'none', i1: 'packet' },
			defaultAwgParams(),
		);
		expect(none.ok).toBe(true);
		if (!none.ok) return;
		expect(none.value.i1).toBe('');
		expect(none.value.signatureHostPreset).toBe('');
	});

	it('round-trips AWG draft from params', () => {
		const params = { ...defaultAwgParams(), jc: 11, signatureHostPreset: 'cdn', i1: 'x' };
		expect(awgDraftFromParams(params)).toMatchObject({
			jc: '11',
			signatureHostPreset: 'cdn',
			i1: 'x',
		});
	});
});

describe('warpForms filters and profiles', () => {
	it('builds filters from draft and enforces protocol rules', () => {
		const draft = {
			...defaultFiltersDraft(),
			excludeColos: ' dme, led ',
			allowedCountries: 'nl, de',
			maxRttMs: '250',
			requireTelegram: true,
			maxCandidates: '12',
			ports: '443, 2408',
			adaptive: true,
			searchSeconds: '30',
		};
		const built = buildFilters(draft);
		expect(built).toEqual({
			ok: true,
			value: {
				protocol: 'awg',
				excludeColos: ['DME', 'LED'],
				allowedCountries: ['NL', 'DE'],
				maxRttMs: 250,
				requireTelegram: true,
				maxCandidates: 12,
				ports: [443, 2408],
				adaptive: true,
				searchSeconds: 30,
			},
		});
		const wg = buildFilters({ ...draft, protocol: 'wg', adaptive: true, searchSeconds: '30' });
		expect(wg.ok).toBe(true);
		if (!wg.ok) return;
		expect(wg.value.adaptive).toBe(false);
		expect(wg.value.searchSeconds).toBe(0);
		expect(buildFilters({ ...draft, maxRttMs: 'bad' })).toEqual({
			ok: false,
			code: 'profile_filters_invalid',
		});
		expect(buildFilters({ ...draft, ports: '0' })).toEqual({
			ok: false,
			code: 'profile_filters_invalid',
		});
		expect(filtersDraftFromFilters(defaultFilters())).toMatchObject({
			protocol: 'awg',
			excludeColos: 'DME, LED',
			maxRttMs: '',
			adaptive: false,
		});
	});

	it('builds profiles for owned WARP and ProtonVPN targets only', () => {
		const warp = target();
		const proton = target({
			mode: 'native',
			id: 't-proton',
			name: 'ProtonVPN',
			isWarp: false,
			isProton: true,
			endpoint: '198.51.100.2:51820',
		});
		const external = target({ id: 't-ext', protected: true, protectReason: 'external' });
		const targets = [warp, proton, external];
		expect(profileTargetSelectable(warp)).toBe(true);
		expect(profileTargetSelectable(proton)).toBe(true);
		expect(profileTargetSelectable(external)).toBe(false);

		const draft = emptyProfileDraft(targets);
		expect(draft.targetKey).toBe(targetKey(warp));
		const built = buildAutopilotProfile({ ...draft, name: ' Auto ', enabled: true }, targets);
		expect(built.ok).toBe(true);
		if (!built.ok) return;
		expect(built.value).toMatchObject({
			id: '',
			name: 'Auto',
			enabled: true,
			targetMode: 'kernel',
			targetId: 't-warp',
			provider: 'warp',
		});

		const protonDraft = {
			...draft,
			name: 'P',
			targetKey: targetKey(proton),
			filters: { ...defaultFiltersDraft(), ports: '51820' },
		};
		const protonBuilt = buildAutopilotProfile(protonDraft, targets);
		expect(protonBuilt.ok).toBe(true);
		if (!protonBuilt.ok) return;
		expect(protonBuilt.value.provider).toBe('proton');
		expect(protonBuilt.value.targetMode).toBe('native');
		expect(protonBuilt.value.filters.ports).toEqual([51820]);

		expect(
			buildAutopilotProfile({ ...draft, targetKey: targetKey(external) }, targets),
		).toEqual({ ok: false, code: 'profile_target_required' });
		expect(buildAutopilotProfile({ ...draft, targetKey: '' }, targets)).toEqual({
			ok: false,
			code: 'profile_target_required',
		});
		expect(buildAutopilotProfile({ ...draft, name: 'bad\nname' }, targets)).toEqual({
			ok: false,
			code: 'profile_name_invalid',
		});
		expect(
			buildAutopilotProfile({ ...draft, filters: { ...defaultFiltersDraft(), ports: 'bad' } }, targets),
		).toEqual({ ok: false, code: 'profile_filters_invalid' });
		const existing = profile({ name: 'Old', targetId: 't-warp' });
		const editDraft = profileDraftFromProfile(existing, targets);
		expect(editDraft).toMatchObject({ id: 'p1', name: 'Old', targetKey: 'kernel:t-warp' });
	});
});

describe('warpForms config mutation helpers', () => {
	it('switches single/multi mode and keeps active profile valid', () => {
		const cfg = cloneConfig({
			...baseConfig(),
			profiles: [profile({ enabled: false }), profile({ id: 'p2', name: 'Second', enabled: true })],
			activeProfileId: '',
		});
		const single = withProfileMode(cfg, 'single');
		expect(single.activeProfileId).toBe('p2');
		expect(single.profiles.map((p) => p.enabled)).toEqual([false, true]);
		const multi = withProfileMode(single, 'multi');
		expect(multi.profileMode).toBe('multi');
		expect(multi.profiles.filter((p) => p.enabled)).toHaveLength(1);
	});

	it('enables, upserts and removes profiles with single-mode semantics', () => {
		const cfg = baseConfig();
		const enabled = withProfileEnabled(cfg, 'p2', true);
		expect(enabled.activeProfileId).toBe('p2');
		expect(enabled.profiles.map((p) => p.enabled)).toEqual([false, true]);
		const disabled = withProfileEnabled(enabled, 'p2', false);
		expect(disabled.activeProfileId).toBe('');
		expect(disabled.profiles.map((p) => p.enabled)).toEqual([false, false]);

		const added = withProfileUpsert(cfg, null, profile({ id: '', name: 'New', enabled: true }));
		expect(added.profiles.map((p) => p.enabled)).toEqual([false, false, true]);
		expect(added.profiles[2]).toMatchObject({ id: '', name: 'New', enabled: true });

		const removed = withProfileRemoved(cfg, 'p1');
		expect(removed.profiles.map((p) => p.id)).toEqual(['p2']);
		expect(removed.activeProfileId).toBe('');

		const renamed = withProfileUpsert(
			cfg,
			1,
			profile({ id: 'p2', name: 'Renamed', enabled: false }),
		);
		expect(renamed.profiles[1].name).toBe('Renamed');
		expect(renamed.activeProfileId).toBe('p1');
	});

	it('clones configs deeply and applies AWG/autoRename updates', () => {
		const cfg = baseConfig();
		const copy = cloneConfig(cfg);
		copy.profiles[0].filters.ports.push(1234);
		expect(cfg.profiles[0].filters.ports).toEqual([]);
		const awg = { ...defaultAwgParams(), jc: 9 };
		const updated = withAwg(cfg, awg);
		expect(updated.awg.jc).toBe(9);
		expect(cfg.awg.jc).toBe(4);
		expect(withAutoRename(cfg, false).autoRename).toBe(false);
	});
});

describe('warpForms tunnel request builders', () => {
	const owned = target();
	const protectedTunnel = target({ id: 't-prot', protected: true });
	const protonTarget = target({
		mode: 'native',
		id: 't-proton',
		name: 'ProtonVPN',
		isWarp: false,
		isProton: true,
		endpoint: '198.51.100.2:51820',
	});
	const filters = defaultFilters();

	it('builds WARP create request with normalized fields and optional AWG/autopilot', () => {
		const res = buildWarpCreateRequest({
			endpoint: ' 198.51.100.1:2408 ',
			colo: ' led ',
			name: ' WARP LED ',
			addressV4: ' 172.16.0.9/32 ',
			mode: 'kernel',
			protocol: 'awg',
			enableAutopilot: true,
			reuseAccount: true,
			awg: { ...defaultAwgParams(), jc: 8 },
			filters,
		});
		expect(res).toEqual({
			ok: true,
			value: {
				action: 'create',
				provider: 'warp',
				endpoint: '198.51.100.1:2408',
				mode: 'kernel',
				colo: 'LED',
				name: 'WARP LED',
				addressV4: '172.16.0.9',
				protocol: 'awg',
				enableAutopilot: true,
				reuseAccount: true,
				awg: { ...defaultAwgParams(), jc: 8 },
				filters,
			},
		});
		const wg = buildWarpCreateRequest({
			endpoint: '198.51.100.1:2408',
			colo: '',
			name: '',
			addressV4: '',
			mode: 'kernel',
			protocol: 'wg',
			enableAutopilot: false,
			reuseAccount: false,
			awg: { ...defaultAwgParams(), jc: 8 },
		});
		expect(wg.ok).toBe(true);
		if (!wg.ok) return;
		expect(wg.value.awg).toBeUndefined();
		expect(wg.value.enableAutopilot).toBeUndefined();
		expect(wg.value.reuseAccount).toBeUndefined();
		expect(wg.value.name).toBeUndefined();
		expect(wg.value.addressV4).toBeUndefined();
		expect(wg.value.colo).toBeUndefined();
	});

	it('rejects invalid WARP create combinations', () => {
		const base = {
			endpoint: '198.51.100.1:2408',
			colo: '',
			name: '',
			addressV4: '',
			mode: 'kernel' as const,
			protocol: 'awg' as const,
			enableAutopilot: false,
			reuseAccount: false,
		};
		expect(buildWarpCreateRequest({ ...base, endpoint: ' ' })).toEqual({
			ok: false,
			code: 'endpoint_required',
		});
		expect(buildWarpCreateRequest({ ...base, endpoint: 'bad' })).toEqual({
			ok: false,
			code: 'endpoint_invalid',
		});
		expect(buildWarpCreateRequest({ ...base, mode: 'native', protocol: 'wg' })).toEqual({
			ok: false,
			code: 'protocol_invalid',
		});
		expect(buildWarpCreateRequest({ ...base, colo: 'bad colo' })).toEqual({
			ok: false,
			code: 'colo_invalid',
		});
		expect(buildWarpCreateRequest({ ...base, addressV4: '127.0.0.1' })).toEqual({
			ok: false,
			code: 'address_invalid',
		});
	});

	it('builds WARP swap for owned WARP tunnel only', () => {
		const res = buildWarpSwapRequest({
			target: owned,
			endpoint: '198.51.100.9:2408',
			colo: 'kja',
			protocol: 'awg',
			enableAutopilot: false,
			awg: defaultAwgParams(),
		});
		expect(res).toEqual({
			ok: true,
			value: {
				action: 'swap',
				provider: 'warp',
				endpoint: '198.51.100.9:2408',
				mode: 'kernel',
				targetId: 't-warp',
				protocol: 'awg',
				colo: 'KJA',
				awg: defaultAwgParams(),
			},
		});
		expect(
			buildWarpSwapRequest({
				target: protectedTunnel,
				endpoint: '198.51.100.9:2408',
				colo: '',
				protocol: 'awg',
				enableAutopilot: false,
			}),
		).toEqual({ ok: false, code: 'target_required' });
		expect(
			buildWarpSwapRequest({
				target: protonTarget,
				endpoint: '198.51.100.9:2408',
				colo: '',
				protocol: 'awg',
				enableAutopilot: false,
			}),
		).toEqual({ ok: false, code: 'target_required' });
		expect(
			buildWarpSwapRequest({
				target: null,
				endpoint: '198.51.100.9:2408',
				colo: '',
				protocol: 'awg',
				enableAutopilot: false,
			}),
		).toEqual({ ok: false, code: 'target_required' });
	});

	it('builds Proton create/swap requests', () => {
		expect(
			buildProtonCreateRequest({
				serverEndpoint: '198.51.100.2:51820',
				mode: 'native',
				name: '',
				enableAutopilot: true,
				filters,
			}),
		).toEqual({
			ok: true,
			value: {
				action: 'create',
				provider: 'proton',
				endpoint: '198.51.100.2:51820',
				mode: 'native',
				enableAutopilot: true,
				filters,
			},
		});
		expect(
			buildProtonCreateRequest({
				serverEndpoint: '',
				mode: 'native',
				name: '',
				enableAutopilot: false,
			}),
		).toEqual({ ok: false, code: 'target_required' });
		expect(
			buildProtonSwapRequest({ target: protonTarget, serverEndpoint: '198.51.100.2:51820' }),
		).toEqual({
			ok: true,
			value: {
				action: 'swap',
				provider: 'proton',
				endpoint: '198.51.100.2:51820',
				mode: 'native',
				targetId: 't-proton',
				enableAutopilot: false,
			},
		});
		expect(
			buildProtonSwapRequest({ target: owned, serverEndpoint: '198.51.100.2:51820' }),
		).toEqual({ ok: false, code: 'target_required' });
	});

	it('builds export request for main account or owned WARP tunnel', () => {
		expect(
			buildExportRequest({
				endpoint: '198.51.100.1:2408',
				colo: ' led ',
				protocol: 'awg',
				awg: defaultAwgParams(),
				target: null,
			}),
		).toEqual({
			ok: true,
			value: {
				endpoint: '198.51.100.1:2408',
				protocol: 'awg',
				colo: 'LED',
				awg: defaultAwgParams(),
			},
		});
		expect(
			buildExportRequest({
				endpoint: '198.51.100.1:2408',
				colo: '',
				protocol: 'wg',
				awg: defaultAwgParams(),
				target: owned,
			}),
		).toEqual({
			ok: true,
			value: {
				endpoint: '198.51.100.1:2408',
				protocol: 'wg',
				targetId: 't-warp',
				mode: 'kernel',
			},
		});
		expect(
			buildExportRequest({
				endpoint: '198.51.100.1:2408',
				colo: '',
				protocol: 'awg',
				target: protonTarget,
			}),
		).toEqual({ ok: false, code: 'target_required' });
		expect(
			buildExportRequest({
				endpoint: 'bad',
				colo: '',
				protocol: 'wg',
				target: null,
			}),
		).toEqual({ ok: false, code: 'endpoint_invalid' });
	});

	it('validates Proton interface and DNS pair together without fallback', () => {
		expect(buildProtonRouteOptions('', '')).toEqual({ ok: true, value: undefined });
		expect(buildProtonRouteOptions(' opkgtun0 ', '1.1.1.1, 2606:4700:4700::1111, 1.1.1.1')).toEqual({
			ok: true,
			value: { ifname: 'opkgtun0', dns: ['1.1.1.1', '2606:4700:4700::1111'] },
		});
		expect(buildProtonRouteOptions('opkgtun0', '')).toEqual({
			ok: false,
			code: 'proton_route_pair_required',
		});
		expect(buildProtonRouteOptions('', '1.1.1.1')).toEqual({
			ok: false,
			code: 'proton_route_pair_required',
		});
		expect(buildProtonRouteOptions('..', '1.1.1.1')).toEqual({
			ok: false,
			code: 'proton_ifname_invalid',
		});
		expect(buildProtonRouteOptions('wg0', 'dns.google')).toEqual({
			ok: false,
			code: 'proton_dns_invalid',
		});
		expect(buildProtonRouteOptions('wg0', '1.1.1.1:53')).toEqual({
			ok: false,
			code: 'proton_dns_invalid',
		});
		for (const badDns of ['0.0.0.0', '::', '0:0:0:0:0:0:0:0', '224.0.0.1', 'ff02::1']) {
			expect(buildProtonRouteOptions('opkgtun10', badDns)).toEqual({
				ok: false,
				code: 'proton_dns_invalid',
			});
		}
	});
});
