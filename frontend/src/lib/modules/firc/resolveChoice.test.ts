import { describe, expect, it } from 'vitest';
import { shownServer } from '$lib/components/routing/dnsServers';
import { dnsModeOf, namedServer, serversOf, serverText, withDnsMode } from './resolveChoice';

describe('DNS группы', () => {
	it.each([
		['auto', { tunnel: true, server: '', fallback: true }],
		['own', { tunnel: true, server: '9.9.9.9', fallback: true }],
		['off', { tunnel: false, server: '', fallback: true }],
	] as const)('%s ↔ resolve', (mode, resolve) => {
		expect(dnsModeOf(resolve)).toBe(mode);
		expect(withDnsMode(mode, { ...resolve })).toEqual(resolve);
	});

	// Мутации: «свои» без сервера; строгость вместе с «как у остальных» — `fircd` откажет.
	it('own servers start with one, the strict mode goes away without the tunnel', () => {
		expect(dnsModeOf(undefined)).toBe('auto');
		expect(dnsModeOf(withDnsMode('own'))).toBe('own');
		const strict = { tunnel: true, server: '1.1.1.1', fallback: false };
		expect(withDnsMode('off', strict)).toEqual({ tunnel: false, server: '', fallback: true });
		expect(withDnsMode('auto', strict)).toEqual({ tunnel: true, server: '', fallback: false });
	});

	// Мутация: скобки у IPv6 терять или оставлять всегда.
	it('servers keep their form both ways', () => {
		const text = '1.1.1.1,9.9.9.9:5353,2606:4700::1111,[2606:4700::1001]:53,https://8.8.8.8/dns-query,tls://dns.example#sni.example';
		expect(serverText(serversOf(text))).toBe(text);
		expect(serversOf(' 1.1.1.1 , 2606:4700::1111')).toEqual(['udp://1.1.1.1', 'udp://[2606:4700::1111]']);
		expect(serversOf('2606:4700::1111').map((s) => shownServer(s))).toEqual([{ way: 'udp', address: '2606:4700::1111' }]);
	});

	it('plain DNS by name is what fircd refuses', () => {
		expect(namedServer('1.1.1.1:53,[::2]:53,::2,https://dns.example/q')).toBeUndefined();
		expect(namedServer('1.1.1.1,dns.example:53')).toBe('dns.example:53');
	});
});
