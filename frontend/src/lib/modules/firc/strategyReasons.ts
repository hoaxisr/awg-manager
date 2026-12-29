// Почему `fircd` отказал, по его коду причины. Текст демона не разбирается.
import { m } from '$lib/i18n';
import { wayName } from './strategyWords';

const WHY: Record<string, () => string> = {
	incoming: m.m_firc_why_incoming,
	handshake: m.m_firc_why_handshake,
	function: m.m_firc_why_function,
	argument: m.m_firc_why_argument,
	file: m.m_firc_why_file,
	nfqws1: m.m_firc_why_nfqws1,
	breaks: m.m_firc_why_breaks,
	no_tls: m.m_firc_why_no_tls,
	no_quic: m.m_firc_why_no_quic,
	http: m.m_firc_why_http,
	gap: m.m_firc_why_gap,
	number: m.m_firc_why_number,
	stages: m.m_firc_why_stages,
	hex_long: m.m_firc_why_hex_long,
	value: m.m_firc_why_value,
	text_long: m.m_firc_why_text_long,
	several: m.m_firc_why_several,
	other: m.m_firc_why_other,
	io: m.m_firc_why_io,
	name: m.m_firc_why_name,
	taken: m.m_firc_why_taken,
	same: m.m_firc_why_same,
	room: m.m_firc_why_room,
	quic_room: m.m_firc_why_quic_room,
	used: m.m_firc_why_used,
	shipped: m.m_firc_why_shipped,
	size: m.m_firc_why_size,
	files_full: m.m_firc_why_files_full,
	no_doh: m.m_firc_why_no_doh,
	no_uplink: m.m_firc_why_no_uplink,
	twice: m.m_firc_why_twice,
	unknown: m.m_firc_why_unknown,
	running: m.m_firc_why_running,
};

/** У этих `arg` — имя, файл или значение; у прочих — число, которое без слов не понять. */
const NAMED = new Set(['handshake', 'function', 'argument', 'file', 'breaks', 'no_quic', 'gap', 'number', 'value', 'several', 'name', 'taken', 'used', 'shipped', 'no_uplink', 'twice', 'unknown']);

/** `null` — кода нет или он незнаком. */
export function reasonOf(code: unknown, arg?: unknown): string | null {
	if (typeof code !== 'string' || !Object.hasOwn(WHY, code)) return null;
	const said = typeof arg === 'string' ? arg : '';
	// У отказа по месту `arg` — сколько лишних.
	const about = !said
		? ''
		: code === 'same'
			? wayName(said)
			: code === 'room' || code === 'quic_room'
				? m.m_firc_over_by({ count: said })
				: NAMED.has(code)
					? said
					: '';
	return about ? `${WHY[code]()}: ${about}` : WHY[code]();
}

/** Отказанный способ: фраза и, если причину нечем назвать, слова демона под «Подробности». */
export function refusedWay({ code, arg, error }: { code?: string; arg?: string; error?: string }): { text: string; raw: string | null } {
	const reason = reasonOf(code, arg);
	return reason === null ? { text: m.m_firc_found_unknown(), raw: error ?? null } : { text: m.m_firc_found_refused({ reason }), raw: null };
}
