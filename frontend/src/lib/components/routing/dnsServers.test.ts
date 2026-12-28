// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { hasKnown, KNOWN, ownServers, readServer, setKnown, setWay, shownServer, wayOf, type DnsWay } from './dnsServers';

const CF = 'https://1.1.1.1/dns-query';
const GOOGLE = 'https://8.8.8.8/dns-query';
const OWN = 'https://dns.example/dns-query';

describe('DNS servers: the known ones', () => {
	it('the way is the one of the first known server; with none there is no way', () => {
		expect([wayOf([OWN, CF, 'tls://8.8.8.8']), wayOf([OWN, 'tls://8.8.8.8', CF])]).toEqual(['https', 'tls']);
		expect([wayOf([]), wayOf([OWN, 'udp://1.1.1.1', 'h3://1.1.1.1/dns-query', 'https://1.1.1.1/other'])]).toEqual([null, null]);
	});

	it('turning on adds to the end, turning off takes out only that one', () => {
		const one = setKnown([OWN], 'tls', KNOWN.quad9, true);
		expect(one).toEqual([OWN, 'tls://9.9.9.9']);
		expect(hasKnown(one, 'tls', KNOWN.quad9)).toBe(true);
		expect(hasKnown(one, 'https', KNOWN.quad9)).toBe(false);
		expect(setKnown([CF, 'tls://1.1.1.1', GOOGLE], 'https', KNOWN.cloudflare, false)).toEqual(['tls://1.1.1.1', GOOGLE]);
	});

	it('another way rewrites the known ones where they stand and leaves the rest', () => {
		const servers = [CF, OWN, 'udp://1.1.1.1', 'https://1.1.1.1/other', GOOGLE];
		const tls = ['tls://1.1.1.1', OWN, 'udp://1.1.1.1', 'https://1.1.1.1/other', 'tls://8.8.8.8'];
		expect(setWay(servers, 'tls')).toEqual(tls);
		expect(setWay(tls, 'https')).toEqual(servers);
		// Уже записанный новым способом стоял среди своих: второй раз он не нужен, а чужие повторы остаются.
		expect(setWay([CF, OWN, OWN, 'tls://1.1.1.1'], 'tls')).toEqual(['tls://1.1.1.1', OWN, OWN]);
	});

	it('a known server asked in another way is among one’s own, with its place', () => {
		expect(ownServers([CF, 'tls://8.8.8.8', OWN])).toEqual([
			{ index: 1, server: 'tls://8.8.8.8' },
			{ index: 2, server: OWN },
		]);
		expect(ownServers([OWN])).toEqual([{ index: 0, server: OWN }]);
	});
});

describe('DNS servers: one’s own', () => {
	const read = (way: DnsWay, text: string) => {
		const { server, problem } = readServer(way, text);
		return server ?? problem;
	};

	it('an address is taken bare, with a port and by name', () => {
		expect(
			(['https', 'h3', 'tls', 'udp', 'tcp'] as const).map((way) => [read(way, '1.2.3.4'), read(way, ' Dns.Example.com. '), read(way, '1.2.3.4:5353')]),
		).toEqual([
			['https://1.2.3.4/dns-query', 'https://dns.example.com/dns-query', 'https://1.2.3.4:5353/dns-query'],
			['h3://1.2.3.4/dns-query', 'h3://dns.example.com/dns-query', 'h3://1.2.3.4:5353/dns-query'],
			['tls://1.2.3.4', 'tls://dns.example.com', 'tls://1.2.3.4:5353'],
			['udp://1.2.3.4', 'udp://dns.example.com', 'udp://1.2.3.4:5353'],
			['tcp://1.2.3.4', 'tcp://dns.example.com', 'tcp://1.2.3.4:5353'],
		]);
		expect(read('https', 'dns.example/my?x=1')).toBe('https://dns.example/my?x=1');
	});

	it('a whole address brings its own way', () => {
		expect(readServer('udp', 'HTTPS://dns.example/id')).toEqual({ way: 'https', server: 'https://dns.example/id', named: true });
		expect(readServer('https', 'udp://9.9.9.9')).toEqual({ way: 'udp', server: 'udp://9.9.9.9', named: false });
	});

	it('what the component refuses is refused here', () => {
		for (const text of ['quic://1.1.1.1', 'http://1.1.1.1', 'sdns://abc']) expect([text, read('https', text)]).toEqual([text, 'way']);
		for (const text of ['', 'https://', '1.2.3', '1.2.3.4:0', '1.2.3.4:70000', 'a b', '1.1.1.1, 8.8.8.8', 'dns.example/a"b', 'dns.example/a b', '+?+', ':53']) {
			expect([text, read('https', text)]).toEqual([text, 'address']);
		}
		for (const way of ['tls', 'udp', 'tcp'] as const) expect(read(way, '1.2.3.4/24')).toBe('address');
	});

	it('an IPv6 address goes in brackets, and only to a plain server', () => {
		expect([read('udp', '2001:db8::1'), read('tcp', '[2001:db8::1]:5353'), read('udp', '[2001:db8::1]')]).toEqual([
			'udp://[2001:db8::1]',
			'tcp://[2001:db8::1]:5353',
			'udp://[2001:db8::1]',
		]);
		for (const way of ['https', 'tls', 'h3'] as const) expect([read(way, '2001:db8::1'), read(way, '[2001:db8::1]:853')]).toEqual(['ipv6', 'ipv6']);
		expect(read('udp', '[2001:db8::zz]')).toBe('address');
	});

	it('only a name has to be looked up', () => {
		expect(['1.2.3.4', 'dns.example', 'udp://[::1]', 'https://9.9.9.9/x', 'tls://dns.example:853'].map((x) => readServer('udp', x).named)).toEqual([
			false,
			true,
			false,
			false,
			true,
		]);
	});

	it('what is shown is read back as the same server', () => {
		const shown = {
			[OWN]: ['https', 'dns.example'],
			'https://dns.example/my': ['https', 'dns.example/my'],
			'https://dns.example/': ['https', 'dns.example/'],
			'h3://1.2.3.4:444/dns-query': ['h3', '1.2.3.4:444'],
			'tls://1.1.1.1': ['tls', '1.1.1.1'],
			'udp://[2001:db8::1]': ['udp', '2001:db8::1'],
			'tcp://[2001:db8::1]:53': ['tcp', '[2001:db8::1]:53'],
		};
		for (const [server, [way, address]] of Object.entries(shown)) {
			expect(shownServer(server)).toEqual({ way, address });
			expect(read(way as DnsWay, address)).toBe(server);
		}
	});

	it('a way the engine does not know is refused, typed or chosen', () => {
		const ways = ['https', 'tls', 'udp'] as const;
		expect(readServer('https', 'h3://dns.example', ways)).toMatchObject({ server: null, problem: 'way' });
		expect(readServer('tcp', '9.9.9.9', ways)).toMatchObject({ server: null, problem: 'way' });
		expect(readServer('https', 'udp://9.9.9.9', ways).server).toBe('udp://9.9.9.9');
	});
});
