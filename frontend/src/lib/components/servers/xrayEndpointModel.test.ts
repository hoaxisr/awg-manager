import { describe, it, expect } from 'vitest';
import { coerceXHTTPTuningForMode, createDefaultTuning, defaultXHTTPMode, effectiveXHTTPDisplay, isKeenDNSHost } from './xrayEndpointModel';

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
