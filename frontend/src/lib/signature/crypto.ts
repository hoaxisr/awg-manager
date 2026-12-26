// SHA-256, HMAC, HKDF и AES-128-GCM для QUIC Initial. Своя реализация, потому что
// crypto.subtle по обычному HTTP недоступен. Секретов здесь нет: ключи Initial
// выводятся из самого пакета (RFC 9001 §5.2), поэтому постоянное время не нужно.

import { cat, toHex, u32, utf8 } from './wire';

const K = [
	0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
	0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
	0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
	0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
	0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
	0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
	0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
	0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const rotr = (x: number, n: number) => (x >>> n) | (x << (32 - n));

export function sha256(data: Uint8Array): Uint8Array {
	const h = [
		0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
	];
	const blocks = new Uint8Array(Math.ceil((data.length + 9) / 64) * 64);
	blocks.set(data);
	blocks[data.length] = 0x80;
	const view = new DataView(blocks.buffer);
	view.setUint32(blocks.length - 4, data.length * 8);
	const w = new Uint32Array(64);
	for (let off = 0; off < blocks.length; off += 64) {
		for (let i = 0; i < 64; i++) {
			if (i < 16) {
				w[i] = view.getUint32(off + 4 * i);
				continue;
			}
			const x = w[i - 15];
			const y = w[i - 2];
			const s0 = rotr(x, 7) ^ rotr(x, 18) ^ (x >>> 3);
			const s1 = rotr(y, 17) ^ rotr(y, 19) ^ (y >>> 10);
			w[i] = w[i - 16] + s0 + w[i - 7] + s1;
		}
		let [a, b, c, d, e, f, g, k] = h;
		for (let i = 0; i < 64; i++) {
			const t1 = (k + (rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25)) + ((e & f) ^ (~e & g)) + K[i] + w[i]) | 0;
			const t2 = ((rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22)) + ((a & b) ^ (a & c) ^ (b & c))) | 0;
			k = g;
			g = f;
			f = e;
			e = (d + t1) | 0;
			d = c;
			c = b;
			b = a;
			a = (t1 + t2) | 0;
		}
		[a, b, c, d, e, f, g, k].forEach((v, i) => (h[i] = (h[i] + v) | 0));
	}
	return cat(...h.map(u32));
}

export function hmacSha256(key: Uint8Array, data: Uint8Array): Uint8Array {
	const block = new Uint8Array(64);
	block.set(key.length > 64 ? sha256(key) : key);
	const inner = sha256(cat(block.map((b) => b ^ 0x36), data));
	return sha256(cat(block.map((b) => b ^ 0x5c), inner));
}

/** RFC 5869; Extract — это hmacSha256(salt, ikm). */
export function hkdfExpand(prk: Uint8Array, info: Uint8Array, length: number): Uint8Array {
	const blocks: Uint8Array[] = [];
	let t = new Uint8Array(0);
	for (let i = 1; (i - 1) * 32 < length; i++) {
		t = new Uint8Array(hmacSha256(prk, cat(t, info, [i])));
		blocks.push(t);
	}
	return cat(...blocks).slice(0, length);
}

/** HKDF-Expand-Label из TLS 1.3 с пустым контекстом (RFC 8446 §7.1). */
export function expandLabel(secret: Uint8Array, label: string, length: number): Uint8Array {
	const full = utf8(`tls13 ${label}`);
	return hkdfExpand(secret, cat([0, length, full.length], full, [0]), length);
}

const xtime = (a: number) => ((a << 1) ^ (a & 0x80 ? 0x1b : 0)) & 0xff;

// S-блок вычисляется: p пробегает степени тройки в GF(2^8), q — обратные к ним.
const SBOX = new Uint8Array(256);
SBOX[0] = 0x63;
for (let i = 0, p = 1, q = 1; i < 255; i++) {
	p ^= xtime(p);
	q ^= q << 1;
	q ^= q << 2;
	q ^= q << 4;
	q &= 0xff;
	if (q & 0x80) q ^= 0x09;
	const rot = (n: number) => ((q << n) | (q >>> (8 - n))) & 0xff;
	SBOX[p] = q ^ rot(1) ^ rot(2) ^ rot(3) ^ rot(4) ^ 0x63;
}

/** AES-128, только шифрование блока (FIPS 197) — GCM и header protection другого не требуют. */
export function aes128(key: Uint8Array): (block: Uint8Array) => Uint8Array {
	const rk = new Uint8Array(176);
	rk.set(key);
	for (let i = 16, rcon = 1; i < 176; i += 4) {
		let t = rk.slice(i - 4, i);
		if (i % 16 === 0) {
			t = new Uint8Array([SBOX[t[1]] ^ rcon, SBOX[t[2]], SBOX[t[3]], SBOX[t[0]]]);
			rcon = xtime(rcon);
		}
		for (let j = 0; j < 4; j++) rk[i + j] = rk[i - 16 + j] ^ t[j];
	}
	return (block) => {
		let s = block.map((b, i) => b ^ rk[i]);
		for (let round = 1; round <= 10; round++) {
			// SubBytes и ShiftRows: состояние лежит по столбцам.
			const n = s.map((_, i) => SBOX[s[(i + 4 * (i % 4)) % 16]]);
			if (round < 10) {
				for (let c = 0; c < 16; c += 4) {
					const col = n.slice(c, c + 4);
					const all = col[0] ^ col[1] ^ col[2] ^ col[3];
					for (let r = 0; r < 4; r++) n[c + r] ^= all ^ xtime(col[r] ^ col[(r + 1) % 4]);
				}
			}
			s = n.map((b, i) => b ^ rk[16 * round + i]);
		}
		return s;
	};
}

const toBig = (b: Uint8Array) => BigInt(`0x${toHex(b)}`);
const R = BigInt(0xe1) << BigInt(120);

/** Умножение в GF(2^128) для GHASH (NIST SP 800-38D §6.3). */
function gmul(x: bigint, y: bigint): bigint {
	const one = BigInt(1);
	let z = BigInt(0);
	for (let i = 127; i >= 0; i--) {
		if ((y >> BigInt(i)) & one) z ^= x;
		x = x & one ? (x >> one) ^ R : x >> one;
	}
	return z;
}

/** AES-128-GCM с 12-байтовым nonce; возвращает шифротекст с тегом. */
export function aesGcmSeal(key: Uint8Array, nonce: Uint8Array, plain: Uint8Array, aad: Uint8Array): Uint8Array {
	const encrypt = aes128(key);
	const counter = (i: number) => encrypt(cat(nonce, u32(i)));
	let stream = new Uint8Array(16);
	const ct = plain.map((b, i) => {
		if (i % 16 === 0) stream = new Uint8Array(counter(2 + i / 16));
		return b ^ stream[i % 16];
	});

	const pad = (d: Uint8Array) => cat(d, new Uint8Array((16 - (d.length % 16)) % 16));
	const input = cat(pad(aad), pad(ct), u32(0), u32(aad.length * 8), u32(0), u32(ct.length * 8));
	const h = toBig(encrypt(new Uint8Array(16)));
	let hash = BigInt(0);
	for (let i = 0; i < input.length; i += 16) hash = gmul(hash ^ toBig(input.subarray(i, i + 16)), h);
	const mask = counter(1);
	const tag = mask.map((b, i) => b ^ Number((hash >> BigInt(120 - 8 * i)) & BigInt(255)));
	return cat(ct, tag);
}
