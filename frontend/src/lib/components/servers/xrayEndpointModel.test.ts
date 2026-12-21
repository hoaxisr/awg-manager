import { describe, it, expect } from 'vitest';
import {
	coerceXHTTPTuningForMode,
	createDefaultTuning,
	effectiveXHTTPDisplay,
	modeOnSchemeSwitch,
	realityCamouflage,
	realityDestIsIp,
} from './xrayEndpointModel';

describe('xhttp mode coercion', () => {
	it('coerces GET tuning on stream-one; endpoint without mode stays packet-up like the backend', () => {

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
			mode: 'packet-up',
			preset: 'cdn_get',
			uplinkMethod: 'GET',
		});
	});
});

describe('modeOnSchemeSwitch', () => {
	it('keeps an explicit packet-up when the endpoint is already direct (re-click KeenDNS tab)', () => {
		expect(modeOnSchemeSwitch('packet-up', 'direct', 'direct')).toBe('packet-up');
	});
	it('keeps packet-up when moving from CDN to a direct scheme', () => {
		expect(modeOnSchemeSwitch('packet-up', 'external_https', 'direct')).toBe('packet-up');
	});
	it('switches stream-one to packet-up when moving to CDN', () => {
		expect(modeOnSchemeSwitch('stream-one', 'direct', 'external_https')).toBe('packet-up');
	});
	it('never touches finiteproto', () => {
		expect(modeOnSchemeSwitch('finiteproto', 'external_https', 'direct')).toBe('finiteproto');
	});
});

describe('Reality: сайт-маскировка', () => {
	it('IP-адрес сайта распознаётся (v4, v6 в скобках), домен — нет', () => {
		expect(realityDestIsIp('1.2.3.4:443')).toBe(true);
		expect(realityDestIsIp('[2001:db8::1]:443')).toBe(true);
		expect(realityDestIsIp('www.microsoft.com:443')).toBe(false);
		expect(realityDestIsIp('')).toBe(false);
	});

	it('маскировка для сводки: SNI, иначе хост сайта без порта', () => {
		expect(realityCamouflage('a.example', 'www.microsoft.com:443')).toBe('a.example');
		expect(realityCamouflage('  ', 'www.microsoft.com:443')).toBe('www.microsoft.com');
	});
});
