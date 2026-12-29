import { onResourceInvalidated } from '$lib/stores/storeRegistry';

// Ключи событий модуля. Тест resources.test.ts сверяет их с resources манифеста
// rust/crates/awgm-mod-firc/manifest.json в обе стороны.
export const FIRC_RESOURCES = ['firc.status', 'firc.data'] as const;

/** Перечитывать и по правке данных, и по смене состояния службы; возвращает отписку. */
export function onFircChange(load: () => unknown): () => void {
	const off = FIRC_RESOURCES.map((key) => onResourceInvalidated(key, () => void load()));
	return () => off.forEach((stop) => stop());
}
