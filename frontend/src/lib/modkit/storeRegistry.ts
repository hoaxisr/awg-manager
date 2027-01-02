// Вместо `$lib/stores/storeRegistry`: подсказки приходят из панели.
import type { PollingStore } from '../stores/polling';
import type { Reasons, ResourceKey } from '../stores/storeRegistry';
import { follow } from './ctx';

export type { Reasons, ResourceKey };

export const onResourceInvalidated = (resource: ResourceKey, fn: (reasons: Reasons) => void): (() => void) =>
	follow((ctx) => ctx.onInvalidated(resource, fn));

export function registerStore<T>(resource: ResourceKey, store: PollingStore<T>, skipReason?: string): void {
	follow((ctx) => {
		// Пока страница была закрыта, подсказок не было.
		store.invalidate();
		return ctx.onInvalidated(resource, (reasons) => {
			if (!skipReason || !reasons || [...reasons].some((reason) => reason !== skipReason)) store.invalidate();
		});
	});
}
