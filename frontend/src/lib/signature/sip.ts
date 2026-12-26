// Два пакета: REGISTER (I1) и повторный REGISTER с Digest (I2), как после 401.
// Всё, кроме Via branch, постоянно внутри генерации: Call-ID, From tag и абонент
// обязаны совпадать в обоих пакетах. Таблицы и порядок заголовков — из
// payloadGen (MIT), Digest — по RFC 2617.

import { pick, randomBytes, randomInt, toHex, tokB, utf8 } from './wire';

const USER_AGENTS = [
	'Linphone/5.2.5 (belle-sip/5.3.90)', 'Zoiper rv2.10.15-mod', 'MicroSIP/3.21.6',
	'baresip 3.8.0', 'Blink 6.0.4 (Windows)', 'Asterisk PBX 20.7.0',
];
const DISPLAY_NAMES = [
	'Alice Carter', 'Bob Smith', 'Support Desk', 'Sales Queue',
	'NOC Bridge', 'Reception', 'Operator', 'Dispatch',
];
const SUPPORTED = [
	'replaces, outbound, path, timer', 'outbound, path, gruu, 100rel',
	'timer, replaces, resource-priority', 'gruu, outbound, path, sec-agree',
];
const ALLOW = [
	'INVITE, ACK, CANCEL, OPTIONS, BYE, REFER, NOTIFY, INFO, MESSAGE, SUBSCRIBE',
	'INVITE, ACK, CANCEL, OPTIONS, BYE, UPDATE, MESSAGE',
	'INVITE, ACK, CANCEL, OPTIONS, BYE, PRACK, UPDATE',
];
const ALLOW_EVENTS = ['presence, message-summary, refer', 'dialog, presence, refer', 'presence, kpml, talk'];
const LOCAL_PORTS = [5060, 5062, 5070, 5080, 5160];
const EXPIRES = [300, 600, 900, 1200, 1800, 3600];
const USER_PREFIXES = ['100', '101', '200', '300', '400', '500', 'alice', 'bob', 'support', 'sales', 'noc', 'ops'];

const hex = (bytes: number) => toHex(randomBytes(bytes));

/** Адрес из RFC 1918. */
function privateIPv4(): string {
	const [net, second] = pick([
		[10, randomInt(256)],
		[172, 16 + randomInt(16)],
		[192, 168],
	]);
	return `${net}.${second}.${randomInt(256)}.${1 + randomInt(254)}`;
}

export function sip(host: string): { i1: string; i2: string } {
	const local = `${privateIPv4()}:${pick(LOCAL_PORTS)}`;
	const user = `${pick(USER_PREFIXES)}${100 + randomInt(900)}`;
	const uri = `sip:${host}`;
	const address = `"${pick(DISPLAY_NAMES)}" <sip:${user}@${host}>`;
	const tag = hex(6);
	const callId = `${hex(12)}@${host}`;
	const tail = [
		`Contact: <sip:${user}@${local};transport=udp>`,
		`User-Agent: ${pick(USER_AGENTS)}`,
		`Allow: ${pick(ALLOW)}`,
		`Supported: ${pick(SUPPORTED)}`,
		`Allow-Events: ${pick(ALLOW_EVENTS)}`,
		`Expires: ${pick(EXPIRES)}`,
		'Content-Length: 0',
		'',
		'',
	];
	const cseq = 1 + randomInt(50);
	const head = `REGISTER ${uri} SIP/2.0\r\nVia: SIP/2.0/UDP ${local};branch=z9hG4bK`;
	const packet = (seq: number, auth: string[]) => {
		const rest = [
			';rport',
			'Max-Forwards: 70',
			`From: ${address};tag=${tag}`,
			`To: ${address}`,
			`Call-ID: ${callId}`,
			`CSeq: ${seq} REGISTER`,
			...auth,
			...tail,
		].join('\r\n');
		return `${tokB(utf8(head))}<rc 18>${tokB(utf8(rest))}`;
	};
	// response — MD5 от случайного и никуда не уходящего пароля, то есть
	// неотличим от 16 случайных байт.
	const authorization =
		`Authorization: Digest username="${user}", realm="${host}", nonce="${hex(16)}", uri="${uri}", ` +
		`response="${hex(16)}", algorithm=MD5, qop=auth, nc=00000001, cnonce="${hex(8)}"`;
	return { i1: packet(cseq, []), i2: packet(cseq + 1, [authorization]) };
}
