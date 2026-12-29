// Почему узел не отвечает: известные коды `fircd` — словами, остальное как есть (без адресов).
import { m } from '$lib/i18n';
import { withoutUrls } from './errors';
import type { NodeCheck } from './tunnelTypes';

/** Причина целиком; `{arg}` — число или имя, которое назвал `fircd`. */
const PRECISE: Record<string, (p: { arg: string }) => string> = {
	dns: m.m_firc_why_dns,
	tcp_refused: m.m_firc_why_tcp_refused,
	tcp_unreachable: m.m_firc_why_tcp_unreachable,
	tcp_timeout: m.m_firc_why_tcp_timeout,
	tls_timeout: m.m_firc_why_tls_timeout,
	tls_closed: m.m_firc_why_tls_closed,
	cert_chain: m.m_firc_why_cert_chain,
	cert_pin: m.m_firc_why_cert_pin,
	decoy: m.m_firc_why_decoy,
	upgrade_status: m.m_firc_why_upgrade_status,
	upgrade_timeout: m.m_firc_why_upgrade_timeout,
	upgrade: m.m_firc_why_upgrade,
	h2_refused: m.m_firc_why_h2_refused,
	h2_status: m.m_firc_why_h2_status,
	venc_keys: m.m_firc_why_venc_keys,
	vless_no_data: m.m_firc_why_vless_no_data,
	hy2_no_answer: m.m_firc_why_hy2_no_answer,
	hy2_auth: m.m_firc_why_hy2_auth,
	hy2_auth_timeout: m.m_firc_why_hy2_auth_timeout,
	quic_closed: m.m_firc_why_quic_closed,
	tt_auth: m.m_firc_why_tt_auth,
	tt_connect_timeout: m.m_firc_why_tt_connect_timeout,
	target_unreachable: m.m_firc_why_target_unreachable,
	target_no_data: m.m_firc_why_target_no_data,
	check_url: m.m_firc_why_check_url,
	check_url_not_http: m.m_firc_why_check_url_not_http,
	check_url_no_tls: m.m_firc_why_check_url_no_tls,
	closed: m.m_firc_why_closed,
	bad_link: m.m_firc_why_bad_link,
	unproven: m.m_firc_why_unproven,
	probe_timeout: m.m_firc_why_probe_timeout,
	bw_status: m.m_firc_why_bw_status,
	bw_limited: m.m_firc_why_bw_limited,
	bw_no_answer: m.m_firc_why_bw_no_answer,
	bw_incomplete: m.m_firc_why_bw_incomplete,
	bw_failed: m.m_firc_why_bw_failed,
};

/** Вступление к техническому тексту `fircd`. */
const LEAD: Record<string, () => string> = {
	tls: m.m_firc_why_tls,
	h2: m.m_firc_why_h2,
	finalmask: m.m_firc_why_finalmask,
	venc: m.m_firc_why_venc,
	quic: m.m_firc_why_quic,
	local: m.m_firc_why_local,
	bw_tls: m.m_firc_why_bw_tls,
};

/** Пропущенный узел: понятную причину — словами, прочие — общей фразой, слова `fircd` — отдельно. */
export function skipOf(reason: string): { why: string; whyMore?: string } {
	if (reason === 'over the 256-node limit') return { why: m.m_firc_skip_limit() };
	if (reason === 'cannot parse the link') return { why: m.m_firc_skip_link() };
	return { why: m.m_firc_skip_other(), whyMore: withoutUrls(reason) };
}

export function whyOf(check: NodeCheck | null | undefined): string | undefined {
	const why = check?.why ? withoutUrls(check.why) : undefined;
	const code = check?.code ?? '';
	const arg = check?.arg ? withoutUrls(check.arg) : '';
	if (Object.hasOwn(LEAD, code)) return why ? `${LEAD[code]()}: ${why}` : LEAD[code]();
	if (!Object.hasOwn(PRECISE, code)) return why;
	const text = PRECISE[code]({ arg });
	if (code === 'target_unreachable') return arg ? `${text}: ${arg}` : text;
	// Без названного числа фраза с дырой хуже текста `fircd`.
	return arg || !PRECISE[code]({ arg: '\0' }).includes('\0') ? text : why;
}
