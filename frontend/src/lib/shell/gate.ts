// Что показать на адресе компонента (panel.md B20): его страницу или состояние.
import { ApiError } from '$lib/api/core';
import type { CatalogEntry, CatalogExternal, CatalogView, ModuleRow, ModuleState, Operation } from '$lib/api/coreModules';
import { m } from '$lib/i18n';
import type { PollingState } from '$lib/stores/polling';
import { pathIn } from '$lib/utils/pathIn';

export interface GateCard {
	kind: 'card';
	/** Имя компонента из адреса; название — в `row`, `entry`, `external` или `operation`. */
	module: string;
	/** `absent` — не установлен; `busy` — над ним идёт операция. */
	view: Exclude<ModuleState, 'running'> | 'absent' | 'busy';
	row?: ModuleRow;
	entry?: CatalogEntry;
	/** Сторонний из нашего списка: ставится по ссылке. */
	external?: CatalogExternal;
	/** Идущая операция, в том числе над другим компонентом. Нет и тогда, когда каталог не понадобился. */
	operation?: Operation;
}

/** Чей это адрес; `base` — под каким все страницы компонента. */
interface Owner {
	module: string;
	base: string;
}

export type Gate =
	| ({ kind: 'page' } & Owner)
	/** Адрес ничей. */
	| { kind: 'none' }
	/** Ответа ещё нет: ни страницы, ни карточки. */
	| { kind: 'wait' }
	/** Прочитать не вышло: состояние неизвестно. `unlisted` — списка компонентов нет и у самого ядра. */
	| { kind: 'error'; error: unknown; unlisted?: true }
	| GateCard;

/** Читается обращением к `current`: каталог запрашивают, только когда без него не решить. */
interface Source<T> {
	readonly current: Pick<PollingState<T>, 'data' | 'error'>;
}

/** Владелец адреса; из двух подходящих — с более длинным. */
function ownerOf(pathname: string, all: { name: string; routes: string[] }[]): Owner | undefined {
	return all
		.flatMap(({ name, routes }) => routes.map((base) => ({ module: name, base })))
		.filter(({ base }) => pathIn(base, pathname) !== undefined)
		.sort((a, b) => b.base.length - a.base.length)[0];
}

/** Адрес стороннего несёт его имя (panel.md B26). */
function thirdParty(pathname: string): Owner | undefined {
	const [base, module] = /^\/x\/(x-[^/]+)/.exec(pathname) ?? [];
	return base ? { module, base } : undefined;
}

/** Операция над компонентом идёт или дойдёт до него: прерванный набор неначатого не начинает. */
const concerns = (op: Operation, name: string) =>
	op.name === name || op.steps.some((s) => s.name === name && (s.state === 'running' || (s.state === 'pending' && op.cancellable)));

/** Отказ из-за конца входа — не о компонентах: после нового входа всё спрашивают заново. */
const signedOut = (e: unknown) => (e instanceof ApiError && e.status === 401) || (e as Error).name === 'AbortError';

const unread = (error: unknown): Gate => (error && !signedOut(error) ? { kind: 'error', error } : { kind: 'wait' });

/** Список компонентов ядро берёт с сервера: пока его нет, о незнакомом адресе сказать нечего. */
function unlisted({ catalogError }: CatalogView): Gate {
	if (!catalogError) return { kind: 'wait' };
	return { kind: 'error', unlisted: true, error: new Error(m.components_gate_unlisted(), { cause: new Error(catalogError.message) }) };
}

/** Установленного называет `GET /api/modules`, остальных — каталог. */
export function gateFor(pathname: string, modules: Source<ModuleRow[]>, catalog: Source<CatalogView>): Gate {
	const rows = modules.current;
	const rowOf = (owner?: Owner) => rows.data?.find((r) => r.name === owner?.module);
	const own = thirdParty(pathname) ?? ownerOf(pathname, rows.data?.map(({ name, ui }) => ({ name, routes: ui.routes })) ?? []);
	const mine = rowOf(own);
	// И после отказа перечитывания: открытую страницу с вводом он не снимает.
	if (own && mine?.state === 'running') return { kind: 'page', ...own };
	if (rows.error || !rows.data) return unread(rows.error);
	if (mine && mine.state !== 'running' && mine.actions.length > 0) return { kind: 'card', module: mine.name, view: mine.state, row: mine };

	const { data, error } = catalog.current;
	// Прежний каталог после отказа не годится: операция в нём могла кончиться.
	if (error || !data) return unread(error);
	// У повреждённого адресов нет, как и у неустановленного: их знает каталог.
	const owner = own ?? ownerOf(pathname, data.modules);
	const row = rowOf(owner);
	if (owner) {
		const { module } = owner;
		const operation = data.operation ?? undefined;
		const entry = data.modules.find((e) => e.name === module);
		const external = data.external.find((e) => e.name === module);
		const card = { kind: 'card', module, row, entry, external, operation } as const;
		if (operation && concerns(operation, module)) return { ...card, view: 'busy' };
		// Работает, а адреса не называл: страница есть только у версии из каталога.
		if (row) return row.state === 'running' ? { kind: 'none' } : { ...card, view: row.state };
		if (entry || external) return { ...card, view: 'absent' };
	}
	return data.receivedAt === null ? unlisted(data) : { kind: 'none' };
}
