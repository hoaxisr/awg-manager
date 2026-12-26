// STUN/TURN-сообщение целиком статично: FINGERPRINT покрывает всё, поэтому
// рантайм-токенов нет. Таблицы и раскладка — из payloadGen (MIT), с тремя
// исправлениями по RFC: Allocate — тип 0x0003 (RFC 5766), REQUESTED-TRANSPORT —
// 4 байта (§14.7), REQUESTED-ADDRESS-FAMILY — 0x0017 (RFC 6156 §4.1.1).

import { cat, pick, randomBytes, randomInt, toHex, tokB, u16, u32, utf8 } from './wire';

interface Provider {
	servers: string[];
	realm: string;
	software: string[];
	/** Доля Allocate, %; 0 — провайдер только отвечает на Binding. */
	allocate: number;
	lifetime: [number, number];
	kind?: 'meta' | 'twilio';
}

const TWILIO_SOFTWARE = ['Twilio WebRTC ICE agent'];

const PROVIDERS: Provider[] = [
	{
		servers: [
			'stun.l.google.com', 'stun1.l.google.com', 'stun2.l.google.com',
			'stun3.l.google.com', 'stun4.l.google.com', 'stun.services.googleapis.com',
			'stun.phonebox.google.com', 'stun.stunprotocol.org',
		],
		realm: 'google.com',
		software: ['Google STUN client'],
		allocate: 0,
		lifetime: [300, 600],
	},
	{
		servers: ['global.stun.twilio.com'],
		realm: 'twilio.com',
		software: TWILIO_SOFTWARE,
		allocate: 0,
		lifetime: [300, 600],
		kind: 'twilio',
	},
	{
		servers: [
			'global.turn.twilio.com', 'de01-1.turn.twilio.com', 'de01-2.turn.twilio.com',
			'sg01-1.turn.twilio.com', 'sg01-2.turn.twilio.com', 'us1-1.turn.twilio.com',
			'us1-2.turn.twilio.com', 'us2-1.turn.twilio.com', 'us2-2.turn.twilio.com',
			'ie01-1.turn.twilio.com', 'ie01-2.turn.twilio.com', 'jp01-1.turn.twilio.com',
			'jp01-2.turn.twilio.com', 'au01-1.turn.twilio.com', 'br01-1.turn.twilio.com',
			'in01-1.turn.twilio.com',
		],
		realm: 'twilio.com',
		software: TWILIO_SOFTWARE,
		allocate: 67,
		lifetime: [300, 600],
		kind: 'twilio',
	},
	{
		servers: ['turn.cloudflare.com', 'webrtc.cloudflare.net', 'spectrum.cloudflare.com', 'calls.cloudflare.com'],
		realm: 'cloudflare.com',
		software: ['Cloudflare WebRTC client'],
		allocate: 67,
		lifetime: [600, 1200],
	},
	{
		servers: [
			'turn.instagram.com', 'stun.whatsapp.com', 'edge-turn.whatsapp.com',
			'turn-messenger.whatsapp.com', 'star.c10r.facebook.com', 'turn.dnsalias.com', 'edge-chat.facebook.com',
		],
		realm: 'facebook.com',
		software: ['WhatsApp/2', 'Instagram/2', 'Messenger WebRTC'],
		allocate: 75,
		lifetime: [180, 600],
		kind: 'meta',
	},
];

const TWILIO_PREFIXES = ['a1b2c3d4e5f6g7h8i9j0', '1a2b3c4d5e6f7g8h9i0j', 'abcdef1234567890abcd', '1234567890abcdef1234'];

function username(kind: Provider['kind'], host: string, allocate: boolean): string {
	const sep = allocate ? '@' : ':';
	// Десять цифр с ненулевой первой.
	if (kind === 'meta') return `WA-${(1 + randomInt(9)) * 1e9 + randomInt(1e9)}${sep}${host}`;
	const suffix = allocate ? String(1000 + randomInt(9000)) : '';
	const id = kind === 'twilio' ? pick(TWILIO_PREFIXES) : toHex(randomBytes(allocate ? 8 : 4));
	return `${id}${suffix}${sep}${host}`;
}

/** TLV: длина в заголовке без набивки, набивка нулями до 4 байт. */
const attr = (type: number, value: Uint8Array | number[]) =>
	cat(u16(type), u16(value.length), value, new Uint8Array((4 - (value.length % 4)) % 4));

export function crc32(data: Uint8Array): number {
	let crc = ~0;
	for (const b of data) {
		crc ^= b;
		for (let i = 0; i < 8; i++) crc = (crc >>> 1) ^ (0xedb88320 & -(crc & 1));
	}
	return ~crc >>> 0;
}

/** Свой домен заменяет и имя сервера, и realm. */
export function stun(custom: string): { host: string; i1: string } {
	const p = pick(PROVIDERS);
	const server = pick(p.servers);
	const host = custom || server;
	const allocate = randomInt(100) < p.allocate;

	const attrs: Uint8Array[] = [];
	if (allocate) {
		const [min, max] = p.lifetime;
		attrs.push(
			attr(0x0014, utf8(custom || p.realm)), // REALM
			attr(0x000d, u32(min + randomInt(max - min))), // LIFETIME
			attr(0x0019, [0x11, 0, 0, 0]), // REQUESTED-TRANSPORT: UDP
			attr(0x0017, [pick([0x01, 0x02]), 0, 0, 0]), // REQUESTED-ADDRESS-FAMILY
		);
	}
	const priority = randomBytes(4);
	priority[0] |= 0x40;
	attrs.push(
		attr(0x8022, utf8(pick(p.software))), // SOFTWARE
		attr(0x0024, priority), // PRIORITY
		attr(pick([0x8029, 0x802a]), randomBytes(8)), // ICE-CONTROLLED / ICE-CONTROLLING
		attr(0x0006, utf8(username(p.kind, host, allocate))), // USERNAME
	);

	const body = cat(...attrs);
	// Длина в заголовке уже учитывает 8 байт FINGERPRINT (RFC 5389 §15.5).
	const message = cat(
		u16(allocate ? 0x0003 : 0x0001),
		u16(body.length + 8),
		u32(0x2112a442),
		randomBytes(12), // transaction id
		body,
	);
	return { host, i1: tokB(cat(message, attr(0x8028, u32(crc32(message) ^ 0x5354554e)))) };
}
