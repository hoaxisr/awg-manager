// Замена движка (ADR-0025): в группе `exclusive` установлен один компонент, новый ставится вместо прежнего.
import type { CatalogView, L10n, ModuleRow, Pending } from '$lib/api/coreModules';
import { m } from '$lib/i18n';
import { titleOf, toggle, type PickSummary } from './view';

/** Прежний движок и тот, что встаёт на его место. */
export interface Swap {
	old: string;
	next: string;
}

/** FIRC — отдельный пакет: без нашего компонента он остаётся на роутере. */
export const FIRC = 'firc';

/** Манифест установленного прочитан не всегда: группа есть и в каталоге. */
const groupOf = (name: string, list: ModuleRow[], cat: CatalogView) =>
	list.find((r) => r.name === name)?.exclusive?.group ?? cat.modules.find((e) => e.name === name)?.exclusive;

/** Прочие из `names` в группе движков `group`. */
function rivals(name: string, group: string | undefined, names: Iterable<string>, list: ModuleRow[], cat: CatalogView): string[] {
	return group === undefined ? [] : [...names].filter((n) => n !== name && groupOf(n, list, cat) === group);
}

/** `toggle`, при котором отмеченный движок один: новый снимает прежнего, а снятый до установки возвращает его. */
export function pick(list: ModuleRow[], cat: CatalogView, checked: Set<string>, name: string, on: boolean): Set<string> {
	let next = toggle(cat, checked, name, on);
	const installed = list.map((r) => r.name);
	if (on) {
		// Движок мог прийти и следом за тем, кому он нужен.
		for (const n of [...next].filter((n) => !checked.has(n))) {
			for (const old of rivals(n, groupOf(n, list, cat), next, list, cat)) next = toggle(cat, next, old, false);
		}
	} else if (!installed.includes(name)) {
		for (const old of rivals(name, groupOf(name, list, cat), installed, list, cat)) next = toggle(cat, next, old, true);
	}
	return next;
}

/** Какой движок набор заменит. */
export function swapOf(list: ModuleRow[], cat: CatalogView, { install, uninstall }: PickSummary): Swap | null {
	for (const next of install) {
		const [old] = rivals(next, groupOf(next, list, cat), uninstall, list, cat);
		if (old !== undefined) return { old, next };
	}
	return null;
}

/** Нет места, пока стоит прежний: ядро снимет его до загрузки нового (`fit`). */
export function tightSwap(cat: CatalogView, { next }: Swap): boolean {
	const e = cat.modules.find((e) => e.name === next);
	return e !== undefined && cat.freeBytes !== null && cat.freeBytes < e.size + e.diskBytes + cat.reserveBytes;
}

/** Кого заменит скачанный сторонний движок; он сам уже стоит — никого. */
export function pendingSwap(p: Pending, list: ModuleRow[], cat: CatalogView): Swap | null {
	const group = p.exclusive?.group;
	const installed = list.map((r) => r.name);
	if (installed.includes(p.name) && groupOf(p.name, list, cat) === group) return null;
	const [old] = rivals(p.name, group, installed, list, cat);
	return old === undefined ? null : { old, next: p.name };
}

/** Что скачанный движок заменит и с какими службами роутера он не уживается. */
export function engineText(p: Pending, list: ModuleRow[], cat: CatalogView, locale: keyof L10n): string | null {
	if (!p.exclusive) return null;
	const swap = pendingSwap(p, list, cat);
	const said = [swap ? m.components_replaces({ name: titleOf(swap.old, list, cat, locale) }) : m.components_third_engine_alone()];
	const names = p.exclusive.locks.map((l) => l.title).join(', ');
	if (names) said.push(m.components_third_engine_locks({ names }));
	return said.join(' ');
}
