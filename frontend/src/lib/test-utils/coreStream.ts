// Поток ядра в тестах:
// `vi.mock('$lib/api/events', () => import('$lib/test-utils/coreStream'))`.
import { vi } from 'vitest';
import { LISTENER_COALESCE_MS, invalidateResource, type ResourceKey } from '$lib/stores/storeRegistry';

/** Подписчики по имени события. */
export const stream = new Map<string, Set<(data: unknown) => void>>();

export function onStream(name: string, fn: (data: unknown) => void) {
	stream.set(name, (stream.get(name) ?? new Set()).add(fn));
	return () => stream.get(name)?.delete(fn);
}

/** Событие ядра: подписчиков будит склейка storeRegistry (нужны фальшивые таймеры). */
export async function event(key: ResourceKey) {
	invalidateResource(key);
	await vi.advanceTimersByTimeAsync(LISTENER_COALESCE_MS);
}
