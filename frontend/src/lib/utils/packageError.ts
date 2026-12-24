import { m } from '$lib/i18n';
import type { FircStatus } from '$lib/types/firc';

/** Отказ в установке пакета (панель, firc, Autolist) по коду; прочие коды — undefined. */
export function packageErrorText(code: string | undefined): string | undefined {
	switch (code) {
		case 'UPDATE_NO_CHECKSUM':
			return m.settings_update_no_checksum();
		case 'UPDATE_CHECK_REQUIRED':
			return m.settings_update_check_required();
		default:
			return undefined;
	}
}

/**
 * Отказ последней операции с пакетом firc; нет отказа — undefined. Какой была операция,
 * статус не говорит: пакета нет — установка; пакет стоит, а отказал репозиторий (есть код) —
 * обновление; иначе это могло быть и удаление.
 */
export function fircOpErrorText(st: FircStatus): string | undefined {
	const { error, errorCode } = st.op;
	if (!error) return undefined;
	const reason = packageErrorText(errorCode) ?? error;
	if (st.state === 'absent') return m.firc_op_install_failed({ reason });
	if (errorCode) return m.firc_op_upgrade_failed({ reason });
	return m.failure_action({ action: m.failure_not_done(), reason });
}
