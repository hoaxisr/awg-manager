// Причина части копии: приходит код (`ReasonCode` ядра и компонента), слова — здесь. Фраза стоит после плашки, поэтому со строчной.
import type { OpError } from '$lib/api/coreModules';
import { m } from '$lib/i18n';
import { worded, type ReasonTexts, type ReasonView } from '$lib/utils/reasonView';

const path = (d: Record<string, unknown>) => ({ path: String(d.path) });

const TEXTS: ReasonTexts = {
	not_installed: m.m_backup_reason_not_installed,
	not_ready: m.m_backup_reason_not_ready,
	newer_schema: (d) => m.m_backup_reason_newer_schema({ need: String(d.need), have: String(d.have) }),
	out_of_scope: m.m_backup_reason_out_of_scope,
	lock_busy: m.m_backup_reason_lock_busy,
	not_regular_file: (d) => m.m_backup_reason_not_regular_file(path(d)),
	file_too_large: (d) => m.m_backup_reason_file_too_large(path(d)),
	too_many_files: (d) => m.m_backup_reason_too_many_files(path(d)),
	unlisted_path: (d) => m.m_backup_reason_unlisted_path(path(d)),
	stop_failed: m.m_backup_reason_stop_failed,
	write_failed: m.m_backup_reason_write_failed,
	interrupted: m.m_backup_reason_interrupted,
	tunnels_failed: m.m_backup_reason_tunnels_failed,
	engine_not_enabled: m.m_backup_reason_engine_not_enabled,
	stopping: m.m_backup_reason_stopping,
	deletes_changed: m.m_backup_reason_deletes_changed,
	not_found: m.m_backup_reason_not_found,
	connection_lost: m.m_backup_reason_connection_lost,
};

/** Слова ядра здесь повторяют фразу или называют компонент по внутреннему имени. */
const SAME = new Set(['not_installed', 'deletes_changed', 'not_found', 'connection_lost']);

export function backupReason(reason: OpError): ReasonView {
	const view = worded(TEXTS, reason);
	return SAME.has(reason.code) ? { text: view.text } : view;
}
