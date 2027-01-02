// Версия компонента: что стоит, что вышло новее и почему это не поставить.
import type { CatalogEntry, L10n, ModuleRow } from '$lib/api/coreModules';
import { m } from '$lib/i18n';

/** Почему версию из списка этому AWG Manager не поставить. */
export type Block = Pick<CatalogEntry, 'needsCore' | 'noVersion'>;

export interface VersionView {
	/** `null` — неизвестна. */
	now: string | null;
	/** Версия из списка: её можно поставить, либо мешает `block`. */
	next: string | null;
	/** Есть что ставить: «Обновить» и размер загрузки. */
	update: boolean;
	size: number;
	/** Что нового в `next`, по строке на пункт. */
	notes: string[];
	block: Block | null;
}

// Номер компонента — X.Y.Z.
const { compare } = new Intl.Collator('en', { numeric: true });

export const blockOf = (e: CatalogEntry | undefined): Block | null => (e && (e.needsCore || e.noVersion) ? e : null);

export const blockText = ({ needsCore }: Block): string =>
	needsCore ? `${m.components_needs()} AWG Manager ${needsCore}` : m.components_reason_no_version();

/** Версия из списка, если стоит новее и годная: переустановка её понизит. */
export const olderOf = (row: ModuleRow, e: CatalogEntry | undefined): string | null =>
	e && row.version && !e.update && compare(e.version, row.version) < 0 ? e.version : null;

/** Нет отличий от списка или стоит новее — только то, что стоит: сказать не о чем. */
export function versionOf(row: ModuleRow, e: CatalogEntry | undefined, locale: keyof L10n): VersionView {
	const now = row.version ?? e?.installedVersion ?? null;
	const same: VersionView = { now, next: null, update: false, size: 0, notes: [], block: null };
	if (!e) return same;
	const block = blockOf(e);
	// Не для этого AWG Manager ядро не сравнивает: `update` тогда всегда `false`.
	const told = block && (row.state === 'outdated' || now === null || compare(e.version, now) > 0);
	if (!e.update && !told) return same;
	return {
		now,
		next: e.version === now ? null : e.version,
		update: e.update,
		size: e.size,
		notes: e.update ? (e.notes?.[locale] ?? '').split('\n').filter(Boolean) : [],
		block: told ? block : null,
	};
}
