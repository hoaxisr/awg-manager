import { writable } from 'svelte/store';
import { api } from '$lib/api/client';
import { onResourceInvalidated } from './storeRegistry';
import type { FircStatus } from '$lib/types/firc';

export const fircStatus = writable<FircStatus | null>(null);
/** Текст последнего сбоя загрузки статуса; null — последняя загрузка удалась. */
export const fircStatusError = writable<string | null>(null);

let statusInflight: Promise<void> | null = null;
let statusDirty = false;

/**
 * Перечитать статус пакета firc. Вызов во время запроса не теряется и не
 * плодит запросы: после текущего уйдёт ещё один (подсказка могла прийти после
 * того, как сервер собрал ответ).
 */
export function refreshFircStatus(): Promise<void> {
	if (statusInflight) {
		statusDirty = true;
		return statusInflight;
	}
	statusInflight = (async () => {
		try {
			do {
				statusDirty = false;
				try {
					fircStatus.set(await api.fircGetStatus());
					fircStatusError.set(null);
				} catch (e) {
					fircStatusError.set((e as Error).message || String(e));
					if (!statusDirty) throw e;
				}
			} while (statusDirty);
		} finally {
			statusInflight = null;
		}
	})();
	return statusInflight;
}

/**
 * Статус сейчас и по каждой подсказке firc (переезд, операции пакета, смена
 * движка). Таймера нет: всё, что меняет состояние, присылает подсказку.
 */
export function watchFircStatus(): () => void {
	const refresh = () => void refreshFircStatus().catch(() => undefined);
	refresh();
	return onResourceInvalidated('firc', refresh);
}

/**
 * AWGM Route ведёт маршрутизацию: признак — selected при любом состоянии
 * пакета; пока статуса нет — движок из настроек sing-box.
 */
export function fircOwnsRouting(status: FircStatus | null, routingEngine: string | undefined): boolean {
	return status !== null ? status.selected : routingEngine === 'firc';
}
