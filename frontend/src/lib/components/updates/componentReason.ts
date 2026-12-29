// Причина состояния компонента: ядро шлёт код (`ReasonCode` в module/reason.rs), слова — здесь.
import type { OpError } from '$lib/api/coreModules';
import { m } from '$lib/i18n';

const TEXTS: Record<string, (d: Record<string, unknown>) => string> = {
	files_damaged: m.components_reason_files_damaged,
	wrong_contract: (d) => m.components_reason_wrong_contract({ contract: String(d.contract) }),
	no_kmod: m.components_reason_no_kmod,
	module_missing: (d) => m.components_reason_module_missing({ name: String(d.module) }),
	start_failed: m.components_reason_start_failed,
	not_ready: (d) => m.components_reason_not_ready({ seconds: String(d.seconds) }),
	refused: m.components_reason_refused,
	blocked_unnamed: m.components_reason_blocked_unnamed,
	events_lost: m.components_reason_events_lost,
	exited: (d) => m.components_reason_exited({ code: String(d.code) }),
	killed: (d) => m.components_reason_killed({ signal: String(d.signal) }),
	exit_unknown: m.components_reason_exit_unknown,
	prior_alive: (d) => m.components_reason_prior_alive({ pid: String(d.pid) }),
	prior_unknown: m.components_reason_prior_unknown,
	prior_gone: m.components_reason_prior_gone,
	not_in_release: m.components_reason_not_in_release,
	catalog_unread: m.components_reason_catalog_unread,
};

/** Слова ядра — со строчной буквы, а здесь это фраза. */
const sentence = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);

export interface ReasonView {
	text: string;
	/** Слова ядра как есть, если в них не то же самое, — под «Подробности». */
	raw?: string;
}

/** Незнакомый код (ядро новее панели) — словами ядра. */
export function reasonView({ code, message, details }: OpError): ReasonView {
	const said = sentence(message);
	const text = Object.hasOwn(TEXTS, code) ? TEXTS[code](details ?? {}) : said;
	return text === said ? { text } : { text, raw: message };
}
