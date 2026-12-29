// Ход скачивания списков группы — единственный поток fircd. Держат его, только пока что-то качается.
import { v1 } from './api';
import type { GroupList } from './groupTypes';

export const isSyncing = (list: GroupList) => list.sync?.state === 'queued' || list.sync?.state === 'fetching';

/** После обрыва заново не открывается: состояние возьмёт следующее чтение. */
export const watchSync = (group: string, onlist: (list: GroupList) => void): (() => void) =>
	v1.sse(`/groups/${group}/sync/events`, ['progress', 'done'], (_, data) => onlist((data as { list: GroupList }).list));
