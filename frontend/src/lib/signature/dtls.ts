// DTLS 1.2 ClientHello, как у WebRTC (раскладка из payloadGen, MIT).

import { TLS_GROUPS, signatureAlgorithmsData, sniData, tlsExt } from './quic';
import { cat, tokB, u16, u16s } from './wire';

const CIPHER_SUITES = [0xc02b, 0xc02f, 0xcca9, 0xc02c, 0x009c, 0x009d];

/**
 * random (`<t><r 28>`) и session_id (`<r 32>`) случайны в каждом рукопожатии;
 * длины считаются по настоящему размеру, поэтому пакет разбирается.
 */
export function dtls(host: string): string {
	const exts = cat(
		tlsExt(0x0000, sniData(host)),
		tlsExt(0x000a, cat(u16(2 * TLS_GROUPS.length), u16s(TLS_GROUPS))),
		tlsExt(0x000b, [0x01, 0x00]), // ec_point_formats: uncompressed
		tlsExt(0x000d, signatureAlgorithmsData()),
		tlsExt(0x000e, [0x00, 0x02, 0x00, 0x01, 0x00]), // use_srtp: AES128_CM_HMAC_SHA1_80
		tlsExt(0x0017), // extended_master_secret
	);
	// Всё после session_id: пустой cookie, наборы, без сжатия, расширения.
	const tail = cat([0], u16(2 * CIPHER_SUITES.length), u16s(CIPHER_SUITES), [1, 0], u16(exts.length), exts);
	// client_version, random, длина session_id, session_id.
	const length = 2 + 32 + 1 + 32 + tail.length;
	const head = cat(
		[0x16], // handshake
		u16(0xfefd), // DTLS 1.2
		new Uint8Array(8), // эпоха и номер записи
		u16(12 + length),
		[0x01, 0], // client_hello
		u16(length),
		new Uint8Array(5), // message_seq и fragment_offset
		[0],
		u16(length),
		u16(0xfefd), // client_version
	);
	return `${tokB(head)}<t><r 28>${tokB(new Uint8Array([32]))}<r 32>${tokB(tail)}`;
}
