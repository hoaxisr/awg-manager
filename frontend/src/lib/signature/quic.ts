// QUIC v1 Initial с настоящим ClientHello: ключи Initial выводятся из DCID,
// поэтому DPI пакет расшифрует — внутри обязан лежать ClientHello, а не мусор.
// Раскладка — из payloadGen (MIT). Здесь же общие с DTLS части TLS.

import { aes128, aesGcmSeal, expandLabel, hmacSha256 } from './crypto';
import { cat, randomBytes, randomInt, tokB, u16, u16s, utf8, varint } from './wire';

/** RFC 9000 §14.1: меньше Initial не бывает. */
export const QUIC_INITIAL_SIZE = 1200;
const AEAD_TAG_LENGTH = 16;
/** До такой длины браузеры дополняют ClientHello. */
const TLS_PADDING_TARGET = 512;
/** RFC 9001 §5.2. */
const QUIC_V1_SALT = new Uint8Array([
	0x38, 0x76, 0x2c, 0xf7, 0xf5, 0x59, 0x34, 0xb3, 0x4d, 0x17,
	0x9a, 0xe6, 0xa4, 0xc8, 0x0c, 0xad, 0xcc, 0xbb, 0x7f, 0x0a,
]);
export const GREASE = Array.from({ length: 16 }, (_, i) => 0x0a0a + i * 0x1010);
const CIPHER_SUITES = [0x1301, 0x1302, 0x1303];
export const TLS_GROUPS = [0x001d, 0x0017, 0x0018];
const SIGNATURE_ALGORITHMS = [0x0403, 0x0804, 0x0401, 0x0503, 0x0805, 0x0501, 0x0806, 0x0601, 0x0807];

/** Расширение TLS: u16(type) u16(len) data. */
export const tlsExt = (type: number, data: ArrayLike<number> = []) => cat(u16(type), u16(data.length), data);

export function sniData(host: string): Uint8Array {
	const name = utf8(host);
	return cat(u16(3 + name.length), [0], u16(name.length), name);
}

export const signatureAlgorithmsData = () =>
	cat(u16(2 * SIGNATURE_ALGORITHMS.length), u16s(SIGNATURE_ALGORITHMS));

/** Всё случайное в пакете QUIC Initial. */
export interface QuicSeed {
	dcid: Uint8Array;
	scid: Uint8Array;
	pn: Uint8Array;
	random: Uint8Array;
	/** Открытый ключ x25519 в key_share. */
	keyShare: Uint8Array;
	grease: [number, number];
}

export function randomQuicSeed(): QuicSeed {
	const first = randomInt(GREASE.length);
	// Второй GREASE обязан отличаться от первого.
	const second = (first + 1 + randomInt(GREASE.length - 1)) % GREASE.length;
	const keyShare = randomBytes(32);
	// u-координата меньше 2^255: у настоящего ключа старший бит всегда нуль.
	keyShare[31] &= 0x7f;
	return {
		dcid: randomBytes(8),
		scid: randomBytes(8),
		pn: randomBytes(4),
		random: randomBytes(32),
		keyShare,
		grease: [GREASE[first], GREASE[second]],
	};
}

function transportParams(scid: Uint8Array): Uint8Array {
	const param = (id: number, value: ArrayLike<number>) => cat(varint(id), varint(value.length), value);
	const num = (id: number, value: number) => param(id, varint(value));
	return cat(
		num(0x01, 30000), // max_idle_timeout
		num(0x03, 1472), // max_udp_payload_size
		num(0x04, 15728640), // initial_max_data
		num(0x05, 6291456), // initial_max_stream_data_bidi_local
		num(0x06, 6291456), // initial_max_stream_data_bidi_remote
		num(0x07, 6291456), // initial_max_stream_data_uni
		num(0x08, 100), // initial_max_streams_bidi
		num(0x09, 100), // initial_max_streams_uni
		num(0x0a, 3), // ack_delay_exponent
		num(0x0b, 25), // max_ack_delay
		param(0x0c, []), // disable_active_migration
		num(0x0e, 8), // active_connection_id_limit
		param(0x0f, scid), // initial_source_connection_id
	);
}

/**
 * TLS 1.3 ClientHello для HTTP/3. legacy_session_id пуст: QUIC-клиенту режим
 * совместимости запрещён (RFC 9001 §8.4), с ним сервер рвёт рукопожатие.
 */
function clientHello(host: string, seed: QuicSeed): Uint8Array {
	const [grease, grease2] = seed.grease;
	const share = cat(u16s([grease, 1]), [0], u16s([0x001d, seed.keyShare.length]), seed.keyShare);
	const exts = cat(
		tlsExt(grease),
		tlsExt(0x0000, sniData(host)),
		tlsExt(0x000a, cat(u16(2 * (1 + TLS_GROUPS.length)), u16s([grease, ...TLS_GROUPS]))),
		tlsExt(0x0010, [0x00, 0x03, 0x02, 0x68, 0x33]), // ALPN h3
		tlsExt(0x0005, [0x01, 0x00, 0x00, 0x00, 0x00]), // status_request
		tlsExt(0x000d, signatureAlgorithmsData()),
		tlsExt(0x0012), // signed_certificate_timestamp
		tlsExt(0x002b, cat([4], u16s([grease, 0x0304]))),
		tlsExt(0x0033, cat(u16(share.length), share)),
		tlsExt(0x002d, [0x01, 0x01]), // psk_key_exchange_modes
		tlsExt(0x0039, transportParams(seed.scid)),
		tlsExt(0x001b, [0x02, 0x00, 0x02]), // compress_certificate: brotli
		tlsExt(grease2),
	);
	// 77 — оценка начала ClientHello, 4 — заголовок самого расширения padding.
	const padding = tlsExt(0x0015, new Uint8Array(Math.max(0, TLS_PADDING_TARGET - 77 - exts.length - 4)));
	const body = cat(
		u16(0x0303),
		seed.random,
		[0], // legacy_session_id
		u16(2 * (1 + CIPHER_SUITES.length)),
		u16s([grease, ...CIPHER_SUITES]),
		[1, 0], // без сжатия
		u16(exts.length + padding.length),
		exts,
		padding,
	);
	return cat([0x01, 0], u16(body.length), body);
}

/** Ключи клиентского Initial (RFC 9001 §5.2). */
export function initialKeys(dcid: Uint8Array) {
	const secret = expandLabel(hmacSha256(QUIC_V1_SALT, dcid), 'client in', 32);
	return {
		key: expandLabel(secret, 'quic key', 16),
		iv: expandLabel(secret, 'quic iv', 12),
		hp: expandLabel(secret, 'quic hp', 16),
	};
}

/** Зашифрованный Initial ровно в QUIC_INITIAL_SIZE байт; номер пакета — 4 байта. */
export function quicInitial(host: string, seed: QuicSeed): Uint8Array {
	const hello = clientHello(host, seed);
	const head = cat(
		[0xc3],
		[0, 0, 0, 1], // QUIC v1
		[seed.dcid.length],
		seed.dcid,
		[seed.scid.length],
		seed.scid,
		[0], // токена нет
	);
	// Поле длины при таком размере пакета — всегда два байта.
	const length = QUIC_INITIAL_SIZE - head.length - 2;
	const header = cat(head, varint(length), seed.pn);
	// Остаток payload — нули, кадры PADDING.
	const payload = new Uint8Array(length - seed.pn.length - AEAD_TAG_LENGTH);
	payload.set(cat([0x06, 0], varint(hello.length), hello)); // CRYPTO со смещением 0

	const keys = initialKeys(seed.dcid);
	const nonce = keys.iv.slice();
	seed.pn.forEach((b, i) => (nonce[8 + i] ^= b));
	const sealed = aesGcmSeal(keys.key, nonce, payload, header);

	// Номер занимает 4 байта — образец начинается с первого байта шифротекста (§5.4.2).
	const mask = aes128(keys.hp)(sealed.subarray(0, 16));
	header[0] ^= mask[0] & 0x0f;
	const pnAt = header.length - seed.pn.length;
	for (let i = 0; i < seed.pn.length; i++) header[pnAt + i] ^= mask[1 + i];
	return cat(header, sealed);
}

export const quic = (host: string) => tokB(quicInitial(host, randomQuicSeed()));
