// Отдельно от resources.ts: тот читает сам реестр.
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import { FIRC_RESOURCES } from './resources';

/** Перечитывать и по правке данных, и по смене состояния службы; возвращает отписку. */
export function onFircChange(load: () => unknown): () => void {
	const off = FIRC_RESOURCES.map((key) => onResourceInvalidated(key, () => void load()));
	return () => off.forEach((stop) => stop());
}
