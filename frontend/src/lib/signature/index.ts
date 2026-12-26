// Генератор сигнатур I1–I5 (маскировочные пакеты AmneziaWG). Работает в
// браузере, без сети и без crypto.subtle; грузится через import() по нажатию.
// Токены только b/t/r/rc: пересечение kernel-модуля и amneziawg-go.

import {
	MAX_SIGNATURE_CHARS,
	calcTotalChars,
	type ProtocolKey,
	type SignatureHostPreset,
	type SignaturePackets,
} from '$lib/utils/protocols';
import { DNS_QUERY_TYPES, dns } from './dns';
import { dtls } from './dtls';
import { CDN_POOL, RU_WHITELIST_POOL, SignatureDomainError, parseDomainList, pickHost } from './hosts';
import { quic } from './quic';
import { sip } from './sip';
import { stun } from './stun';
import { pick } from './wire';

export { SignatureDomainError };

type Built = { host: string; i1: string; i2?: string };

const simple = (build: (host: string) => string) => (custom: string): Built => {
	const host = custom || pickHost();
	return { host, i1: build(host) };
};

const BUILDERS: Record<ProtocolKey, (custom: string) => Built> = {
	quic_initial: simple(quic),
	stun,
	dns: simple((host) => dns(host, pick(DNS_QUERY_TYPES))),
	dtls: simple(dtls),
	sip: (custom) => {
		const host = custom || pickHost();
		return { host, ...sip(host) };
	},
};

/** Пустая строка — имя выбирает сам профиль. Свой домен важнее пула. */
function chooseDomain(domain: string, preset: SignatureHostPreset): string {
	const own = parseDomainList(domain);
	if (own.length) return pick(own);
	if (preset === 'ru_whitelist') return pick(RU_WHITELIST_POOL);
	if (preset === 'cdn') return pick(CDN_POOL);
	if (preset === 'custom') throw new SignatureDomainError(domain);
	return '';
}

/**
 * `domain` — одно имя или список (берётся случайное). Возвращает зашитое в
 * пакеты имя и все пять полей: незанятые пусты.
 */
export function generateSignature(
	protocol: ProtocolKey,
	opts: { domain?: string; hostPreset?: SignatureHostPreset } = {},
): { domain: string; packets: SignaturePackets } {
	const { host, i1, i2 = '' } = BUILDERS[protocol](chooseDomain(opts.domain ?? '', opts.hostPreset ?? 'default'));
	const packets = { i1, i2, i3: '', i4: '', i5: '' };
	// Не влезает только пара SIP с длинным доменом: остаётся первый REGISTER, он годен и сам по себе.
	if (calcTotalChars(packets) > MAX_SIGNATURE_CHARS) packets.i2 = '';
	return { domain: host, packets };
}
