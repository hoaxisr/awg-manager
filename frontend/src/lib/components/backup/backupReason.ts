// Причина части копии: ядро шлёт код (`ReasonCode` в backup/reason.rs), слова — здесь. Фраза стоит после плашки, поэтому со строчной.
import type { OpError } from '$lib/api/coreModules';
import { m } from '$lib/i18n';
import { worded, type ReasonTexts, type ReasonView } from '$lib/utils/reasonView';

const path = (d: Record<string, unknown>) => ({ path: String(d.path) });

const TEXTS: ReasonTexts = {
	not_installed: m.backup_reason_not_installed,
	not_ready: m.backup_reason_not_ready,
	newer_schema: (d) => m.backup_reason_newer_schema({ need: String(d.need), have: String(d.have) }),
	out_of_scope: m.backup_reason_out_of_scope,
	lock_busy: m.backup_reason_lock_busy,
	not_regular_file: (d) => m.backup_reason_not_regular_file(path(d)),
	file_too_large: (d) => m.backup_reason_file_too_large(path(d)),
	too_many_files: (d) => m.backup_reason_too_many_files(path(d)),
	unlisted_path: (d) => m.backup_reason_unlisted_path(path(d)),
	stop_failed: m.backup_reason_stop_failed,
	write_failed: m.backup_reason_write_failed,
	interrupted: m.backup_reason_interrupted,
	tunnels_failed: m.backup_reason_tunnels_failed,
	engine_not_enabled: m.backup_reason_engine_not_enabled,
	stopping: m.backup_reason_stopping,
};

export function backupReason(reason: OpError): ReasonView {
	const view = worded(TEXTS, reason);
	// Слова ядра здесь те же «компонент не установлен».
	return reason.code === 'not_installed' ? { text: view.text } : view;
}
