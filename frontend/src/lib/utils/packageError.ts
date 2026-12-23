import { m } from '$lib/i18n';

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
