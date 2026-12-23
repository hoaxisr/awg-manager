import { notifications } from '$lib/stores/notifications';
import { notifyActionFailure } from '$lib/utils/failure';
import { setSettings as setGlobalSettings } from '$lib/stores/settings';
import type { Settings } from '$lib/types';

/** Настройки, открытые на странице: одни на все вкладки, переживают их смену. */
export class SettingsEditor {
	settings: Settings;
	saving = $state(false);

	constructor(settings: Settings) {
		this.settings = $state.raw(settings);
	}

	/**
	 * Запрос → общий стор → уведомление. `fail` — что не вышло; причину из
	 * ответа сервера добавит само уведомление.
	 */
	async save(
		request: () => Promise<Settings>,
		ok: string,
		fail: string,
	): Promise<void> {
		this.saving = true;
		try {
			this.settings = await request();
			setGlobalSettings(this.settings);
			notifications.success(ok);
		} catch (e) {
			notifyActionFailure(fail, e);
		} finally {
			this.saving = false;
		}
	}
}
