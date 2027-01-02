// Причина состояния компонента: ядро шлёт код (`ReasonCode` в module/reason.rs), слова — здесь.
import type { OpError } from '$lib/api/coreModules';
import { m } from '$lib/i18n';
import { worded, type ReasonTexts } from '$lib/utils/reasonView';

const TEXTS: ReasonTexts = {
	files_damaged: m.components_reason_files_damaged,
	wrong_contract: (d) => m.components_reason_wrong_contract({ contract: String(d.contract) }),
	needs_core: (d) => m.components_reason_needs_core({ version: String(d.core) }),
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
	no_version: m.components_reason_no_version,
	update_unfinished: m.components_reason_update_unfinished,
	restore_incomplete: m.components_reason_restore_incomplete,
};

export const reasonView = (reason: OpError) => worded(TEXTS, reason);
