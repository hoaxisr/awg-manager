// Подписи маскировки. Без Svelte и запросов.
import { m } from '$lib/i18n';
import type { AwgParams, TunnelMasking } from './api';

const KINDS: Record<AwgParams['signatureProfile'], () => string> = {
	quic_initial: () => 'QUIC',
	dns: () => 'DNS',
	dtls: () => 'DTLS',
	custom: m.m_freevpn_mask_custom,
	none: m.m_freevpn_mask_none,
};

/** «QUIC, подобрана автоматически». Незнакомый вид называется как есть. */
export function maskingText({ generated, awg }: TunnelMasking): string {
	const kind = KINDS[awg.signatureProfile]?.() ?? awg.signatureProfile;
	// «Без маскировки под протокол» подбирать или задавать нечего.
	if (awg.signatureProfile === 'none') return kind;
	return generated ? m.m_freevpn_mask_generated({ kind }) : m.m_freevpn_mask_manual({ kind });
}
