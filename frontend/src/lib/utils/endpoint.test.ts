import { describe, expect, it } from 'vitest';
import {
	bracketIPv6Host,
	emptyEndpointDescription,
	emptyEndpointPlaceholder,
	formatHostPort,
	isValidEndpointHost,
	resolveClientEndpointHost,
} from './endpoint';

describe('resolveClientEndpointHost', () => {
	it('prefers stored override, then KeenDNS, then WAN', () => {
		expect(resolveClientEndpointHost('1.2.3.4', 'router.keenetic.pro', '9.9.9.9')).toBe('1.2.3.4');
		expect(resolveClientEndpointHost('', 'router.keenetic.pro', '9.9.9.9')).toBe('router.keenetic.pro');
		expect(resolveClientEndpointHost('', '', '9.9.9.9')).toBe('9.9.9.9');
	});
});

describe('emptyEndpointDescription', () => {
	it('mentions KeenDNS when domain is configured', () => {
		expect(emptyEndpointDescription('router.keenetic.pro')).toContain('KeenDNS');
		expect(emptyEndpointDescription('')).toContain('внешний IP роутера');
	});
});

describe('emptyEndpointPlaceholder', () => {
	it('shows KeenDNS domain or WAN IP fallback', () => {
		expect(emptyEndpointPlaceholder('router.keenetic.pro', '1.2.3.4')).toBe('router.keenetic.pro');
		expect(emptyEndpointPlaceholder('', '1.2.3.4')).toBe('1.2.3.4');
		expect(emptyEndpointPlaceholder('', '', true)).toBe('Определение WAN IP...');
	});
});

describe('isValidEndpointHost', () => {
	it('accepts empty, IP and domain', () => {
		expect(isValidEndpointHost('')).toBe(true);
		expect(isValidEndpointHost('203.0.113.1')).toBe(true);
		expect(isValidEndpointHost('2001:db8::1')).toBe(true);
		expect(isValidEndpointHost('[2001:db8::1]')).toBe(true);
		expect(isValidEndpointHost('vpn.example.com')).toBe(true);
		expect(isValidEndpointHost('vpn.xn--e1afmkfd.xn--p1ai')).toBe(true);
		expect(isValidEndpointHost('[203.0.113.1]')).toBe(false);
		expect(isValidEndpointHost('[2001:db8::1]:51820')).toBe(false);
		expect(isValidEndpointHost('203.0.113.1:51820')).toBe(false);
		expect(isValidEndpointHost('bad host')).toBe(false);
	});

	it('rejects out-of-range IPv4 octets', () => {
		expect(isValidEndpointHost('999.999.999.999')).toBe(false);
		expect(isValidEndpointHost('256.0.0.1')).toBe(false);
	});
});

describe('bracketIPv6Host', () => {
	it('brackets only IPv6 literals', () => {
		expect(bracketIPv6Host('2001:db8::1')).toBe('[2001:db8::1]');
		expect(bracketIPv6Host('203.0.113.1')).toBe('203.0.113.1');
		expect(bracketIPv6Host('vpn.example.com')).toBe('vpn.example.com');
	});
});

describe('formatHostPort', () => {
	it('joins host and port, omits port 0 (server with port ranges only)', () => {
		expect(formatHostPort('h.example', 443)).toBe('h.example:443');
		expect(formatHostPort('h.example', 0)).toBe('h.example');
	});
});
