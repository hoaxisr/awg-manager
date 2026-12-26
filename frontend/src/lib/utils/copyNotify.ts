import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import { copyToClipboard } from './clipboard';

/** Копирует и говорит, вышло ли. */
export async function copyNotify(text: string): Promise<void> {
	if (await copyToClipboard(text)) notifications.success(m.common_copied());
	else notifications.error(m.tunnels_copy_failed());
}
