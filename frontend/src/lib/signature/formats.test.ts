import { describe, expect, it } from 'vitest';
import { dns } from './dns';
import { dtls } from './dtls';
import { sip } from './sip';
import { crc32, stun } from './stun';
import { render, tokens } from './testkit';

/** TLV после 20-байтового заголовка STUN. */
function stunAttrs(msg: Buffer) {
	const out = new Map<number, Buffer>();
	for (let p = 20; p < msg.length; ) {
		const len = msg.readUInt16BE(p + 2);
		out.set(msg.readUInt16BE(p), msg.subarray(p + 4, p + 4 + len));
		p += 4 + Math.ceil(len / 4) * 4;
		expect(p).toBeLessThanOrEqual(msg.length);
	}
	return out;
}

/** Много генераций: ветки Allocate и провайдеров выпадают случайно. */
const messages = (custom = '') =>
	Array.from({ length: 300 }, () => {
		const { host, i1 } = stun(custom);
		expect(tokens(i1).map(([tag]) => tag)).toEqual(['b']);
		return { host, msg: render(i1) };
	});

describe('dns и dtls: строки прежнего генератора', () => {
	it('dns_qname', () => {
		expect(dns('online.sberbank.ru', 65)).toBe(
			'<r 2><b 0x01000001000000000001066f6e6c696e65087362657262616e6b027275000041000100002904d0000000000000>',
		);
		expect(dns('online.sberbank.ru', 1)).toBe(
			'<r 2><b 0x01000001000000000001066f6e6c696e65087362657262616e6b027275000001000100002904d0000000000000>',
		);
	});

	it('dtls_lengths', () => {
		expect(dtls('gosuslugi.ru')).toBe(
			'<b 0x16fefd000000000000000000ae010000a200000000000000a2fefd><t><r 28><b 0x20><r 32><b 0x00000cc02bc02fcca9c02c009c009d0100004c00000011000f00000c676f7375736c7567692e7275000a00080006001d00170018000b00020100000d00140012040308040401050308050501080606010807000e0005000200010000170000>',
		);
		// Длинное имя: все три длины следуют за настоящим размером.
		const pkt = render(dtls(`${'a'.repeat(63)}.${'b'.repeat(61)}.ru`));
		expect(pkt.readUInt16BE(11)).toBe(pkt.length - 13);
		expect(pkt.readUIntBE(14, 3)).toBe(pkt.length - 25);
		expect(pkt.readUIntBE(22, 3)).toBe(pkt.length - 25);
	});
});

describe('stun', () => {
	it('stun_fingerprint', () => {
		expect(crc32(Buffer.from('123456789'))).toBe(0xcbf43926);
		for (const { msg } of messages()) {
			expect([1, 3]).toContain(msg.readUInt16BE(0));
			expect(msg.readUInt32BE(4)).toBe(0x2112a442);
			expect(msg.readUInt16BE(2)).toBe(msg.length - 20);
			const fp = msg.subarray(-8);
			expect(fp.readUInt32BE(0)).toBe(0x80280004);
			expect(fp.readUInt32BE(4)).toBe((crc32(msg.subarray(0, -8)) ^ 0x5354554e) >>> 0);
			const attrs = stunAttrs(msg);
			expect(attrs.has(0x8022)).toBe(true);
			expect(attrs.get(0x0024)![0] & 0x40).toBe(0x40);
			expect(attrs.get(attrs.has(0x8029) ? 0x8029 : 0x802a)!.length).toBe(8);
		}
	});

	it('stun_allocate', () => {
		const all = messages();
		const allocate = all.filter(({ msg }) => msg.readUInt16BE(0) === 3);
		expect(allocate.length).toBeGreaterThan(0);
		expect(allocate.length).toBeLessThan(all.length);
		for (const { host, msg } of allocate) {
			const attrs = stunAttrs(msg);
			expect([...attrs.get(0x0019)!]).toEqual([0x11, 0, 0, 0]);
			const family = attrs.get(0x0017)!;
			expect([1, 2]).toContain(family[0]);
			expect([...family.subarray(1)]).toEqual([0, 0, 0]);
			const lifetime = attrs.get(0x000d)!.readUInt32BE(0);
			expect(lifetime).toBeGreaterThanOrEqual(180);
			expect(lifetime).toBeLessThan(1200);
			expect(attrs.get(0x0014)!.toString()).toMatch(/^(twilio|cloudflare|facebook)\.com$/);
			expect(attrs.get(0x0006)!.toString().endsWith(`@${host}`)).toBe(true);
		}
		const users = all.map(({ msg }) => stunAttrs(msg).get(0x0006)!.toString());
		expect(users.some((u) => /^WA-[1-9]\d{9}[:@]/.test(u))).toBe(true);
		expect(users.some((u) => /^[0-9a-f]{8}:stun/.test(u))).toBe(true);
		expect(users.filter((u) => u.endsWith(':global.stun.twilio.com')).every((u) => /^[0-9a-f]{8}:/.test(u))).toBe(true);
	});

	it('stun_custom_domain', () => {
		for (const { host, msg } of messages('gosuslugi.ru')) {
			expect(host).toBe('gosuslugi.ru');
			const attrs = stunAttrs(msg);
			expect(attrs.get(0x0006)!.toString()).toMatch(/[:@]gosuslugi\.ru$/);
			if (msg.readUInt16BE(0) === 3) expect(attrs.get(0x0014)!.toString()).toBe('gosuslugi.ru');
		}
	});
});

describe('sip', () => {
	const lines = (pattern: string) => render(pattern).toString().split('\r\n');
	const names = (l: string[]) => l.slice(1, -2).map((s) => s.slice(0, s.indexOf(':')));
	const line = (l: string[], header: string) => l.find((s) => s.startsWith(`${header}:`))!;

	it('sip_register_then_digest', () => {
		const { i1, i2 } = sip('example.com');
		const [first, second] = [lines(i1), lines(i2)];
		const order = [
			'Via', 'Max-Forwards', 'From', 'To', 'Call-ID', 'CSeq', 'Contact',
			'User-Agent', 'Allow', 'Supported', 'Allow-Events', 'Expires', 'Content-Length',
		];
		expect(names(first)).toEqual(order);
		expect(names(second)).toEqual(order.toSpliced(6, 0, 'Authorization'));
		for (const [pattern, l] of [[i1, first], [i2, second]] as const) {
			expect(tokens(pattern).map(([tag, arg]) => (tag === 'b' ? tag : `${tag} ${arg}`))).toEqual(['b', 'rc 18', 'b']);
			expect(l[0]).toBe('REGISTER sip:example.com SIP/2.0');
			expect(l[1]).toMatch(/^Via: SIP\/2\.0\/UDP (10|172|192)\.[\d.]+:5\d{3};branch=z9hG4bKx{18};rport$/);
			expect(l.slice(-3)).toEqual(['Content-Length: 0', '', '']);
		}
		for (const h of ['Call-ID', 'From', 'To']) expect(line(second, h)).toBe(line(first, h));
		expect(line(first, 'From').replace(/;tag=[0-9a-f]{12}$/, '').slice(6)).toBe(line(first, 'To').slice(4));
		const seq = (l: string[]) => Number(line(l, 'CSeq').split(' ')[1]);
		expect(seq(second)).toBe(seq(first) + 1);
		expect(line(second, 'Authorization')).toMatch(
			/^Authorization: Digest username="(\w+)", realm="example\.com", nonce="[0-9a-f]{32}", uri="sip:example\.com", response="[0-9a-f]{32}", algorithm=MD5, qop=auth, nc=00000001, cnonce="[0-9a-f]{16}"$/,
		);
	});

	it('sip_private_address', () => {
		const address = () => lines(sip('example.com').i1)[1].split(' ')[2].split(':')[0];
		for (let i = 0; i < 200; i++) {
			expect(address()).toMatch(/^(10\.\d+|172\.(1[6-9]|2\d|3[01])|192\.168)\.\d+\.\d+$/);
		}
	});
});
