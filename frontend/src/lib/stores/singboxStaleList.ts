import { api } from '$lib/api/client';
import { fakeipConfig } from './fakeipConfig';
import { singboxRouter } from './singboxRouter';

/** Сервер отклонил правку по устаревшему номеру строки — перечитываем тот же список. */
export function reloadStaleSingboxLists(): void {
	api.setEntryChangedHandler((list) => void (list === 'fakeip' ? fakeipConfig : singboxRouter).loadAll());
}
