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

/** Незнакомый вид называется как есть. */
export const kindName = (profile: AwgParams['signatureProfile']): string => KINDS[profile]?.() ?? profile;

export const KIND_OPTIONS = (): { value: AwgParams['signatureProfile']; label: string }[] =>
	(Object.keys(KINDS) as AwgParams['signatureProfile'][]).map((value) => ({
		value,
		label: value === 'quic_initial' ? m.m_freevpn_mask_quic_long() : kindName(value),
	}));

/** «Лишних пакетов 11, по 32–90 байт». */
export const junkText = ({ jc, jmin, jmax }: AwgParams): string => m.m_freevpn_junk_packets({ jc, jmin, jmax });

/** «QUIC, подобрана автоматически». */
export function maskingText({ generated, awg }: TunnelMasking): string {
	const kind = kindName(awg.signatureProfile);
	// «Без маскировки под протокол» подбирать или задавать нечего.
	if (awg.signatureProfile === 'none') return kind;
	// Ядро вид сигнатуры не хранит: `custom` приходит и за подобранную, если она уже не та, что в настройках.
	if (awg.signatureProfile === 'custom') return generated ? m.m_freevpn_mask_auto() : kind;
	return generated ? m.m_freevpn_mask_generated({ kind }) : m.m_freevpn_mask_manual({ kind });
}
