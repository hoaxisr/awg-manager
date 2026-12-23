// @vitest-environment node
import { describe, expect, it } from 'vitest';
import type { SignatureProfile, TunnelTarget } from './api';
import {
	SIGNATURE_PROFILES,
	buildAwgParams,
	defaultAwgDraft,
	findTunnelIpv4Conflict,
	isValidContentPadding,
	isValidEndpoint,
	parseMtuInput,
	parseRouteFields,
	parseTunnelIpv4,
	suggestFreeTunnelIpv4,
	targetSelectable,
} from './warpForms';

function sampleTarget(over: Partial<TunnelTarget> = {}): TunnelTarget {
	return {
		mode: 'kernel',
		id: 't-1',
		name: 'WARP Main',
		iface: 'OpkgTun1',
		endpoint: '162.159.192.1:2408',
		addressV4: '172.16.0.2',
		isWarp: true,
		owned: true,
		running: true,
		protected: false,
		protectReason: '',
		...over,
	};
}

describe('warpForms (WARP-only validation)', () => {
	it('only allows none and custom signature profiles (item #6)', () => {
		expect(SIGNATURE_PROFILES).toEqual(['none', 'custom']);
		const badDraft = { ...defaultAwgDraft(), signatureProfile: 'quic_initial' as unknown as SignatureProfile };
		expect(buildAwgParams(badDraft)).toEqual({ ok: false, error: 'signature_invalid' });
	});

	it('requires non-empty I1 for custom signature and clears I1..I5 for none', () => {
		const missing = buildAwgParams({ ...defaultAwgDraft(), signatureProfile: 'custom', i1: '   ' });
		expect(missing).toEqual({ ok: false, error: 'i1_required' });

		const customOk = buildAwgParams({
			...defaultAwgDraft(),
			signatureProfile: 'custom',
			i1: ' <b 0x0102> ',
			i2: '<r 16>',
		});
		expect(customOk.ok).toBe(true);
		if (customOk.ok) {
			expect(customOk.value.i1).toBe('<b 0x0102>');
			expect(customOk.value.i2).toBe('<r 16>');
		}

		const noneOk = buildAwgParams({
			...defaultAwgDraft(),
			signatureProfile: 'none',
			i1: '<b 0x0102>',
		});
		expect(noneOk.ok).toBe(true);
		if (noneOk.ok) {
			expect(noneOk.value.i1).toBe('');
		}
	});

	it('validates Jc/Jmin/Jmax and contentPadding bounds', () => {
		expect(buildAwgParams({ ...defaultAwgDraft(), jc: '129' })).toEqual({ ok: false, error: 'jc_invalid' });
		expect(buildAwgParams({ ...defaultAwgDraft(), jmin: '80', jmax: '70' })).toEqual({
			ok: false,
			error: 'jmax_invalid',
		});
		expect(isValidContentPadding('')).toBe(true);
		expect(isValidContentPadding('10-100')).toBe(true);
		expect(isValidContentPadding('100-10')).toBe(false);
		expect(isValidContentPadding('abc')).toBe(false);
	});

	it('validates IPv4/IPv6 endpoints', () => {
		expect(isValidEndpoint('162.159.192.1:2408')).toBe(true);
		expect(isValidEndpoint('[2606:4700:d0::a29f:c001]:2408')).toBe(true);
		expect(isValidEndpoint('162.159.192.1')).toBe(false);
		expect(isValidEndpoint('162.159.192.999:2408')).toBe(false);
		expect(isValidEndpoint('162.159.192.1:0')).toBe(false);
	});

	it('detects IPv4 conflicts and suggests a free address', () => {
		const targets = [sampleTarget({ addressV4: '172.16.0.2/32', name: 'WARP Main' })];
		expect(parseTunnelIpv4('172.16.0.2/32')?.normalized).toBe('172.16.0.2');
		expect(parseTunnelIpv4('127.0.0.1')).toBeNull();

		const conflict = findTunnelIpv4Conflict('172.16.0.2', targets, ['172.16.0.3']);
		expect(conflict).toEqual({ conflict: true, host: '172.16.0.2', tunnelName: 'WARP Main' });

		const freeIp = suggestFreeTunnelIpv4('172.16.0.2', targets, ['172.16.0.3']);
		expect(freeIp).toBe('172.16.0.4');
	});

	it('validates MTU and route pair fields', () => {
		expect(parseMtuInput('')).toEqual({ ok: true, value: undefined });
		expect(parseMtuInput('1280')).toEqual({ ok: true, value: 1280 });
		expect(parseMtuInput('500')).toEqual({ ok: false });

		expect(parseRouteFields('', '')).toEqual({ ok: true, value: undefined });
		expect(parseRouteFields('OpkgTun0', '1.1.1.1, 8.8.8.8')).toEqual({
			ok: true,
			value: { ifname: 'OpkgTun0', dns: ['1.1.1.1', '8.8.8.8'] },
		});
		expect(parseRouteFields('OpkgTun0', '')).toEqual({ ok: false });
		expect(parseRouteFields('OpkgTun0', '0.0.0.0')).toEqual({ ok: false });
	});

	it('allows selecting only owned, non-protected WARP targets', () => {
		expect(targetSelectable(sampleTarget())).toBe(true);
		expect(targetSelectable(sampleTarget({ owned: false }))).toBe(false);
		expect(targetSelectable(sampleTarget({ protected: true }))).toBe(false);
		expect(targetSelectable(sampleTarget({ isWarp: false }))).toBe(false);
	});
});
