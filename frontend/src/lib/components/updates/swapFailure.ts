// Отказ половины замены движка: повторять надо всю пару, поэтому какая она, говорит ядро, а не память страницы.
import type { CatalogView, KeepSettings, ModuleRow, OpError } from '$lib/api/coreModules';
import { m } from '$lib/i18n';
import type { Swap } from './replace';

export interface FailedSwap extends Swap {
	/** Что просили сделать с настройками прежнего. */
	settings: KeepSettings;
}

const named = (e: OpError | null | undefined, key: string): string | undefined => {
	const v = e?.details?.[key];
	return typeof v === 'string' ? v : undefined;
};

/** Пара, половина которой — `name`. */
function pairOf(name: string, cat: CatalogView): Swap | null {
	const e = cat.errors[name];
	if (e.kind === 'install') {
		const old = named(e, 'occupied');
		return old === undefined ? null : { old, next: name };
	}
	// После «Удалить всё равно» отказ прежнего уже не о замене, а отказ нового всё ещё называет его.
	const waiting = [...Object.entries(cat.errors), [cat.probeError?.name, cat.probeError] as const];
	const next = named(e, 'replacedBy') ?? waiting.find(([, w]) => named(w, 'occupied') === name)?.[0];
	return next === undefined ? null : { old: name, next };
}

/** Чем отказ `name` отличается от обычного; `null` — он не о замене. `swap: null` — пару не повторить. */
export function swapFailure(name: string, list: ModuleRow[], cat: CatalogView, title: (name: string) => string) {
	const pair = pairOf(name, cat);
	if (!pair) return null;
	const old = cat.errors[pair.old];
	// Стороннего нового в выпуске нет, а скачанное стёрто.
	const known = cat.modules.some((e) => e.name === pair.next);
	// Прежний уже снят — осталось только поставить нового.
	const stands = list.some((r) => r.name === pair.old);
	const swap: FailedSwap | null = known && stands ? { ...pair, settings: old?.kind === 'uninstall' ? old.settings : 'keep' } : null;
	/** Новый не ставился: прежний не снялся. */
	const stuck = name === pair.next && cat.errors[name].code === 'conflict';
	const again = swap && (stuck || name === pair.old) ? m.components_fail_swap_hint({ name: title(pair.next) }) : '';
	return {
		swap,
		text: stuck ? m.components_fail_stuck({ name: title(pair.old) }) : null,
		hint: known ? again : m.components_fail_swap_third(),
	};
}
