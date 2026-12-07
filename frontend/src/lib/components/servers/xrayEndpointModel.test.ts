import { describe, it, expect } from 'vitest';
import { coerceXHTTPTuningForMode, createDefaultTuning, defaultXHTTPMode, effectiveXHTTPDisplay, isKeenDNSHost, modeOnSchemeSwitch } from './xrayEndpointModel';

describe('isKeenDNSHost', () => {
	it('recognizes Keenetic / Netcraze / CrazeDNS hostnames', () => {
		expect(isKeenDNSHost('connect.myrouter.crazedns.ru')).toBe(true);
		expect(isKeenDNSHost('VLESS.TEST.KEENETIC.PRO')).toBe(true);
		expect(isKeenDNSHost('edge.home.netcraze.club')).toBe(true);
	});

	it('returns false for custom CDN domains or empty strings', () => {
		expect(isKeenDNSHost('cdn.example.com')).toBe(false);
		expect(isKeenDNSHost('')).toBe(false);
		expect(isKeenDNSHost(undefined)).toBe(false);
	});

	it('matches backend DefaultXHTTPMode and coerces GET tuning on stream-one', () => {
		expect(defaultXHTTPMode('connect.myrouter.crazedns.ru', 'external_https')).toBe('stream-one');
		expect(defaultXHTTPMode('custom.example.com', 'direct')).toBe('stream-one');
		expect(defaultXHTTPMode('cdn.example.com', 'external_https')).toBe('packet-up');

		const ep = {
			id: 'ep-1',
			name: 'KeenDNS',
			enabled: true,
			connection_way: 'direct' as const,
			origin_type: 'public_address' as const,
			public_domain: 'connect.myrouter.crazedns.ru',
			mode: 'stream-one',
			uplink_method: 'GET',
			xhttp_tuning: createDefaultTuning('cdn_get'),
		};
		coerceXHTTPTuningForMode(ep);
		expect(ep.uplink_method).toBe('POST');
		expect(ep.xhttp_tuning.preset).toBe('live_low_latency');
		expect(ep.xhttp_tuning.uplink_method).toBe('POST');

		const fallbackDisplay = effectiveXHTTPDisplay(
			{
				id: 'ep-2',
				name: 'KeenDNS fallback',
				enabled: true,
				connection_way: 'direct',
				origin_type: 'public_address',
				public_domain: 'connect.myrouter.crazedns.ru',
			},
			createDefaultTuning('cdn_get'),
			'GET'
		);
		expect(fallbackDisplay).toEqual({
			mode: 'stream-one',
			preset: 'live_low_latency',
			uplinkMethod: 'POST',
		});
	});
});

describe('modeOnSchemeSwitch', () => {
	it('keeps an explicit packet-up when the endpoint is already direct (re-click KeenDNS tab)', () => {
		expect(modeOnSchemeSwitch('packet-up', 'direct', 'direct')).toBe('packet-up');
	});
	it('switches CDN packet-up to stream-one when moving to a direct scheme', () => {
		expect(modeOnSchemeSwitch('packet-up', 'external_https', 'direct')).toBe('stream-one');
	});
	it('switches stream-one to packet-up when moving to CDN', () => {
		expect(modeOnSchemeSwitch('stream-one', 'direct', 'external_https')).toBe('packet-up');
	});
	it('never touches finiteproto', () => {
		expect(modeOnSchemeSwitch('finiteproto', 'external_https', 'direct')).toBe('finiteproto');
	});
});
