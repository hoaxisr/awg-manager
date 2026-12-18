import { downloadCause, retainedHint } from './downloadProgress';
import { m, type UiText } from '$lib/i18n';

// Отказ NO_SPACE бэкенд пишет по-русски — для UI берём строку каталога
// отложенным вызовом, чтобы она следовала за сменой языка (#964).
export function singboxErrorText(e: unknown): UiText {
	const code = (e as { body?: { code?: string } })?.body?.code;
	if (code === 'RECOVERY_RUNNING') return () => m.singbox_reinstall_stop();
	if (code === 'SYNC_INCOMPLETE') return () => m.singbox_sync_failed();
	if (code === 'SYNC_CHANGED') return () => m.singbox_sync_changed();
	if (code === 'INSTALL_IN_PROGRESS') return () => m.singbox_sync_busy();
	if (code === 'NO_SPACE') {
		return () => [m.singbox_error_no_space(), retainedHint(e)].filter(Boolean).join(' ');
	}
	const message = e instanceof Error ? e.message : String(e);
	if (retainedHint(e)) return () => downloadCause(message) + ' ' + retainedHint(e);
	return message;
}
