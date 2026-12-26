import { createCipheriv, createHash, createHmac, hkdfSync, randomBytes } from 'node:crypto';
import { describe, expect, it } from 'vitest';
import { aes128, aesGcmSeal, hkdfExpand, hmacSha256, sha256 } from './crypto';
import { unhex } from './testkit';
import { toHex } from './wire';

const random = (n: number) => new Uint8Array(randomBytes(n));
const LENGTHS = [0, 1, 15, 16, 17, 55, 56, 63, 64, 65, 200, 1154];

describe('crypto против node:crypto', () => {
	it('sha256 и hmac на случайных входах', () => {
		for (const n of LENGTHS) {
			const data = random(n);
			expect(toHex(sha256(data))).toBe(createHash('sha256').update(data).digest('hex'));
			for (const k of [8, 64, 65]) {
				const key = random(k);
				expect(toHex(hmacSha256(key, data))).toBe(createHmac('sha256', key).update(data).digest('hex'));
			}
		}
	});

	it('aes_gcm_matches_node', () => {
		for (const n of LENGTHS) {
			const [key, nonce, plain, aad] = [random(16), random(12), random(n), random(n % 40)];
			const node = createCipheriv('aes-128-gcm', key, nonce).setAAD(aad);
			const want = Buffer.concat([node.update(plain), node.final(), node.getAuthTag()]);
			expect(toHex(aesGcmSeal(key, nonce, plain, aad))).toBe(want.toString('hex'));
		}
	});

	it('hkdf: RFC 5869, пример 1, и node на длинном выводе', () => {
		const ikm = unhex('0b'.repeat(22));
		const salt = unhex('000102030405060708090a0b0c');
		const info = unhex('f0f1f2f3f4f5f6f7f8f9');
		const prk = hmacSha256(salt, ikm);
		expect(toHex(prk)).toBe('077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5');
		expect(toHex(hkdfExpand(prk, info, 42))).toBe(
			'3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865',
		);
		expect(toHex(hkdfExpand(prk, info, 100))).toBe(
			Buffer.from(hkdfSync('sha256', ikm, salt, info, 100)).toString('hex'),
		);
	});

	it('aes128: FIPS 197, приложения B и C.1', () => {
		const enc = (key: string, block: string) => toHex(aes128(unhex(key))(unhex(block)));
		expect(enc('2b7e151628aed2a6abf7158809cf4f3c', '3243f6a8885a308d313198a2e0370734')).toBe(
			'3925841d02dc09fbdc118597196a0b32',
		);
		expect(enc('000102030405060708090a0b0c0d0e0f', '00112233445566778899aabbccddeeff')).toBe(
			'69c4e0d86a7b0430d8cdb78070b4c55a',
		);
	});
});
