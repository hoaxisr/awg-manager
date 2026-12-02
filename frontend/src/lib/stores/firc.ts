import { writable } from 'svelte/store';
import { api } from '$lib/api/client';
import { onResourceInvalidated } from './storeRegistry';
import type { FircStatus } from '$lib/types/firc';

export const fircStatus = writable<FircStatus | null>(null);

let statusInflight: Promise<void> | null = null;

/** Перечитать статус пакета firc; одновременные вызовы делят один запрос. */
export function refreshFircStatus(): Promise<void> {
	statusInflight ??= (async () => {
		try {
			fircStatus.set(await api.fircGetStatus());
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
