// Отдельно от resources.ts: тот читает сам реестр.
import { onResourceInvalidated, type Reasons } from '$lib/stores/storeRegistry';
import { FIRC_PARTS, type FircPart } from './resources';

/** Чтения по частям `fircd`: что перечитать, когда он назвал эту. */
export type ByPart = Partial<Record<FircPart, () => unknown>>;

const isPart = (reason: string): reason is FircPart => (FIRC_PARTS as readonly string[]).includes(reason);

/**
 * `load` — перечитать всё: сменилось состояние службы, прошла правка, поток событий прервался. Названа только часть —
 * зовётся её чтение из `byPart`, а о незаявленной части не читается ничего. Возвращает отписку.
 */
export function onFircChange(load: () => unknown, byPart: ByPart): () => void {
	const onData = (reasons: Reasons) => {
		const parts = [...(reasons ?? [])].filter(isPart);
		if (!reasons || parts.length < reasons.size) return void load();
		for (const read of new Set(parts.map((part) => byPart[part]))) void read?.();
	};
	const off = [onResourceInvalidated('firc.status', () => void load()), onResourceInvalidated('firc.data', onData)];
	return () => off.forEach((stop) => stop());
}
