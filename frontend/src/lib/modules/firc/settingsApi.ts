// Настройки `fircd` за прокси модуля: ключ из firc.conf → значение (swagger, types.SettingsRes).
import { v1 } from './api';

export type SettingValue = string | number | boolean | string[];

export interface SettingsRes {
	settings: Record<string, SettingValue>;
	/** `restart` — действует после перезапуска. */
	classes: Record<string, 'live' | 'restart'>;
	/** Записаны, но ещё не действуют. */
	pendingRestart: string[];
}

export const getSettings = () => v1.get<SettingsRes>('/system/settings');
/** Только изменённое. Отказ — `firc.daemon` с `details.field`. */
export const putSettings = (settings: Record<string, SettingValue>) =>
	v1.put<{ pendingRestart: string[] }>('/system/settings', { settings });
