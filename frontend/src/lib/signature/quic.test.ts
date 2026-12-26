import { createCipheriv, createDecipheriv, createHash, createPrivateKey, createPublicKey } from 'node:crypto';
import { describe, expect, it } from 'vitest';
import { aes128 } from './crypto';
import { GREASE, initialKeys, quic, quicInitial, randomQuicSeed } from './quic';
import { tokens, unhex } from './testkit';
import { toHex } from './wire';

/** Читает big-endian поля по порядку. */
function reader(buf: Buffer) {
	let at = 0;
	const take = (n: number) => {
		if (at + n > buf.length) throw new Error('выход за пакет');
		return buf.subarray(at, (at += n));
	};
	const num = (n: number) => take(n).readUIntBE(0, n);
	const varint = () => {
		const len = 1 << (buf[at] >> 6);
		return num(len) % 2 ** (8 * len - 2);
	};
	return { take, num, varint, sized: (n: number) => take(num(n)), at: () => at, left: () => buf.length - at };
}

/** Снимает защиту Initial так, как наблюдатель: зная только сам пакет. */
function openInitial(pkt: Buffer) {
	const r = reader(pkt);
	expect(r.num(1) & 0xf0).toBe(0xc0);
	expect(r.num(4)).toBe(1);
	const dcid = r.sized(1);
	const scid = r.sized(1);
	expect(r.varint()).toBe(0); // токен
	const length = r.varint();
	expect(length).toBe(r.left());
	const pnAt = r.at();
	const keys = initialKeys(new Uint8Array(dcid));
	const mask = hpMask(keys.hp, pkt.subarray(pnAt + 4, pnAt + 20));
	const header = Buffer.from(pkt.subarray(0, pnAt + 4));
	header[0] ^= mask[0] & 0x0f;
	expect(header[0]).toBe(0xc3);
	const nonce = Buffer.from(keys.iv);
	for (let i = 0; i < 4; i++) {
		header[pnAt + i] ^= mask[1 + i];
		nonce[8 + i] ^= header[pnAt + i];
	}
	const gcm = createDecipheriv('aes-128-gcm', keys.key, nonce);
	gcm.setAAD(header).setAuthTag(pkt.subarray(pkt.length - 16));
	const payload = Buffer.concat([gcm.update(pkt.subarray(pnAt + 4, pkt.length - 16)), gcm.final()]);
	return { dcid, scid, payload };
}

function hpMask(key: Uint8Array, block: Buffer) {
	const c = createCipheriv('aes-128-ecb', key, null).setAutoPadding(false);
	return c.update(block);
}

/** ClientHello из расшифрованного Initial: расширения по порядку. */
function clientHello(payload: Buffer) {
	const frame = reader(payload);
	expect([frame.num(1), frame.varint()]).toEqual([0x06, 0]); // CRYPTO @0
	const hello = reader(frame.take(frame.varint()));
	expect(frame.take(frame.left()).every((b) => b === 0)).toBe(true); // PADDING
	expect(hello.num(1)).toBe(1);
	const body = reader(hello.sized(3));
	expect(hello.left()).toBe(0);
	expect(body.num(2)).toBe(0x0303);
	body.take(32);
	expect(body.num(1)).toBe(0); // session_id (RFC 9001 §8.4)
	expect(body.sized(2).subarray(2).toString('hex')).toBe('130113021303');
	expect([...body.sized(1)]).toEqual([0]);
	const exts = reader(body.sized(2));
	expect(body.left()).toBe(0);
	const list: [number, Buffer][] = [];
	while (exts.left()) list.push([exts.num(2), exts.sized(2)]);
	return list;
}

describe('quic', () => {
	it('rfc9001_a1_keys', () => {
		const keys = initialKeys(unhex('8394c8f03e515708'));
		expect(toHex(keys.key)).toBe('1f369613dd76d5467730efcbe3b1a22d');
		expect(toHex(keys.iv)).toBe('fa044b2f42a3fd3b46fb255c');
		expect(toHex(keys.hp)).toBe('9f50449e04a0e810283a1e9933adedd2');
		// A.2: маска header protection для образца из пакета.
		const mask = aes128(keys.hp)(unhex('d1b1c98dd7689fb8ec11d242b123dc9b'));
		expect(toHex(mask.subarray(0, 5))).toBe('437b9aec36');
	});

	it('quic_decrypts', () => {
		for (const host of ['gosuslugi.ru', `${'a'.repeat(63)}.${'b'.repeat(61)}.ru`]) {
			const [token, ...rest] = tokens(quic(host));
			expect(rest).toEqual([]);
			const pkt = Buffer.from(token[1], 'hex');
			expect(pkt.length).toBe(1200);
			const { dcid, scid, payload } = openInitial(pkt);
			expect([dcid.length, scid.length]).toEqual([8, 8]);
			const exts = clientHello(payload);
			const find = (type: number) => exts.find(([t]) => t === type)![1];
			expect(exts.length).toBe(14);
			expect(find(0x0000).subarray(5).toString()).toBe(host);
			expect(find(0x0010).toString('hex')).toBe('0003026833');
			expect(find(0x0039).includes(Buffer.concat([Buffer.from([0x0f, 8]), scid]))).toBe(true);
			// GREASE первым и предпоследним, различные; padding последним.
			const [first, second, last] = [exts[0][0], exts[12][0], exts[13][0]];
			expect(GREASE).toContain(first);
			expect(GREASE).toContain(second);
			expect(second).not.toBe(first);
			expect(last).toBe(0x0015);
		}
	});

	it('байт в байт с генератором Go на тех же случайных числах', () => {
		const run = (base: number, n = 8) => new Uint8Array(Array.from({ length: n }, (_, i) => base + i));
		const priv = createPrivateKey({
			key: Buffer.from(`302e020100300506032b656e04220420${'07'.repeat(32)}`, 'hex'),
			format: 'der',
			type: 'pkcs8',
		});
		const pkt = quicInitial('gosuslugi.ru', {
			dcid: run(0x10),
			scid: run(0x20),
			pn: run(0x30, 4),
			random: run(0x40, 32),
			keyShare: new Uint8Array(createPublicKey(priv).export({ format: 'der', type: 'spki' }).subarray(-32)),
			grease: [GREASE[1], GREASE[14]],
		});
		expect(createHash('sha256').update(pkt).digest('hex')).toBe(
			'a2d6d98c5a35a52f9151d212785235e153cf69f78eb2241330af094eb92e551c',
		);
	});

	it('случайные поля не повторяются, key_share похож на ключ x25519', () => {
		const seeds = Array.from({ length: 64 }, randomQuicSeed);
		for (const field of ['dcid', 'scid', 'pn', 'random', 'keyShare'] as const) {
			expect(new Set(seeds.map((s) => toHex(s[field]))).size).toBe(64);
		}
		expect(seeds.every((s) => s.keyShare[31] < 0x80 && s.grease[0] !== s.grease[1])).toBe(true);
	});
});
