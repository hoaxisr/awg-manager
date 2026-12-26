// Что показать на адресе компонента (panel.md B20): его страницу или состояние.
import { ApiError } from '$lib/api/core';
import type { CatalogEntry, CatalogExternal, CatalogView, ModuleRow, ModuleState, Operation } from '$lib/api/coreModules';
import { m } from '$lib/i18n';
import { moduleOf } from '$lib/modules/routes';
import type { PollingState } from '$lib/stores/polling';

export interface GateCard {
	kind: 'card';
	/** Имя компонента из адреса; название — в `row`, `entry`, `external` или `operation`. */
	module: string;
	/** `absent` — не установлен; `unknown` — такого нет нигде; `busy` — над ним идёт операция. */
	view: Exclude<ModuleState, 'running'> | 'absent' | 'unknown' | 'busy';
	row?: ModuleRow;
	entry?: CatalogEntry;
	/** Сторонний из нашего списка: ставится по ссылке. */
	external?: CatalogExternal;
	/** Идущая операция, в том числе над другим компонентом. Нет и тогда, когда каталог не понадобился. */
	operation?: Operation;
}

export type Gate =
	| { kind: 'page' }
	/** Ответа ещё нет: ни страницы, ни карточки. */
	| { kind: 'wait' }
	/** Прочитать не вышло: состояние неизвестно. */
	| { kind: 'error'; error: unknown }
	| GateCard;

/** Читается обращением к `current`: каталог запрашивают, только когда без него не решить. */
interface Source<T> {
	readonly current: Pick<PollingState<T>, 'data' | 'error'>;
}

const PAGE: Gate = { kind: 'page' };

/** Операция над компонентом идёт или дойдёт до него: прерванный набор неначатого не начинает. */
const concerns = (op: Operation, name: string) =>
	op.name === name || op.steps.some((s) => s.name === name && (s.state === 'running' || (s.state === 'pending' && op.cancellable)));

/** Отказ из-за конца входа — не о компонентах: после нового входа всё спрашивают заново. */
const signedOut = (e: unknown) => (e instanceof ApiError && e.status === 401) || (e as Error).name === 'AbortError';

const unread = (error: unknown): Gate => (error && !signedOut(error) ? { kind: 'error', error } : { kind: 'wait' });

export function gateFor(pathname: string, modules: Source<ModuleRow[]>, catalog: Source<CatalogView>): Gate {
	const module = moduleOf(pathname);
	if (!module) return PAGE;

	const rows = modules.current;
	const row = rows.data?.find((r) => r.name === module);
	// И после отказа перечитывания: открытую страницу с вводом он не снимает.
	if (row?.state === 'running') return PAGE;
	if (rows.error || !rows.data) return unread(rows.error);
	if (row && row.actions.length > 0) return { kind: 'card', module, view: row.state, row };

	const { data, error } = catalog.current;
	// Прежний каталог после отказа не годится: операция в нём могла кончиться.
	if (error || !data) return unread(error);
	const operation = data.operation ?? undefined;
	const entry = data.modules.find((e) => e.name === module);
	const external = data.external.find((e) => e.name === module);
	const card = { kind: 'card', module, row, entry, external, operation } as const;
	if (operation && concerns(operation, module)) return { ...card, view: 'busy' };
	if (row) return { ...card, view: row.state };
	if (entry || external) return { ...card, view: 'absent' };
	// Каталог выпуска без компонентов — не прочитан самим ядром: «нет такой страницы» было бы ложью.
	if (data.modules.length === 0) return { kind: 'error', error: new Error(m.components_catalog_unread()) };
	return { ...card, view: 'unknown' };
}
