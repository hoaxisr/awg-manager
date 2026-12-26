import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import { notifyActionFailure } from '$lib/utils/failure';
import { pageState } from './pageState.svelte';

/**
 * Восстановление данных — из файла и из снимка: только запрос. Признак общий для обеих карточек
 * и переживает уход со вкладки: второе восстановление поверх идущего запускать
 * нельзя.
 */
export function restoreOp() {
	const op = pageState('restore', () => ({ restoring: false }));

	async function run(action: () => Promise<unknown>) {
		op.restoring = true;
		try {
			await action();
			notifications.success(m.settings_backup_restored());
		} catch (e) {
			notifyActionFailure(m.settings_backup_restore_failed(), e);
		}
		op.restoring = false;
	}

	return {
		get restoring() {
			return op.restoring;
		},
		run,
	};
}
