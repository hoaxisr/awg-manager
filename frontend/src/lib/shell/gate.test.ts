import { describe, expect, it } from 'vitest';
import { ApiError } from '$lib/api/core';
import type { CatalogEntry, CatalogExternal, CatalogView, ModuleRow, Operation } from '$lib/api/coreModules';
import { m } from '$lib/i18n';
import { failure } from '$lib/utils/failure';
import { gateFor, type Gate } from './gate';

const row = (over: Partial<ModuleRow> = {}): ModuleRow => ({
	name: 'hello',
	version: '3.0.0',
	source: 'catalog',
	title: { ru: 'Заметка', en: 'Note' },
	description: { ru: '', en: '' },
	state: 'stopped',
	actions: ['start', 'reset'],
	menu: [],
	ui: { routes: ['/hello'] },
	...over,
});
const op = (over: Partial<Operation> = {}): Operation => ({ id: 1, name: 'hello', kind: 'install', cancellable: false, steps: [], ...over });
const entry = { name: 'hello', routes: ['/hello'], installed: false } as unknown as CatalogEntry;
const external = { name: 'x-foo', url: 'https://e/x' } as CatalogExternal;
const cat = (over: Partial<CatalogView> = {}) =>
	({ modules: [{ name: 'shoes', routes: ['/engine/shoes'] }, entry], external: [], operation: null, receivedAt: 1, catalogError: null, ...over }) as unknown as CatalogView;

/** Обращение к источнику, без которого решают, — ошибка. */
const unasked = {
	get current(): never {
		throw new Error('лишний запрос');
	},
};
const got = <T>(data: T | null, error: unknown = null) => ({ current: { data, error } });
const at = (path: string, rows: ModuleRow[], catalog?: CatalogView) => gateFor(path, got(rows), catalog ? got(catalog) : unasked);
const view = (gate: Gate) => (gate.kind === 'card' ? gate.view : gate.kind);
const page = (module: string, base: string) => ({ kind: 'page', module, base });
const routes = (...list: string[]) => ({ ui: { routes: list } });
/** Список с сервера не получен ни разу. */
const unlisted = (error: string | null) => cat({ modules: [], receivedAt: null, catalogError: error === null ? null : { code: 'download_failed', message: error } });

describe('gate_table', () => {
	it('адрес ничей — «не найдено», граница — по сегменту', () => {
		for (const path of ['/no-such', '/hello-world', '/hell', '/engine', '/x/', '/x/hello', '/x/x-foo']) {
			expect(at(path, [], cat()), path).toEqual({ kind: 'none' });
			expect(at(path, [row({ state: 'running' })], cat()), path).toEqual({ kind: 'none' });
		}
	});

	it('работает — страница, и на вложенном адресе; каталог не нужен и во время операции', () => {
		expect(at('/hello', [row({ state: 'running' })])).toEqual(page('hello', '/hello'));
		expect(at('/hello/sub/1', [row({ state: 'running', actions: [] })])).toEqual(page('hello', '/hello'));
	});

	it('из двух подходящих адресов — длинный, в любом порядке; один компонент — с тем, что открыт', () => {
		const rows = [row({ state: 'running', ...routes('/engine', '/other') }), row({ name: 'deep', state: 'running', ...routes('/engine/deep') })];
		for (const list of [rows, [...rows].reverse()]) {
			expect(at('/engine/deep/1', list)).toEqual(page('deep', '/engine/deep'));
			expect(at('/engine/deeper', list)).toEqual(page('hello', '/engine'));
			expect(at('/other', list)).toEqual(page('hello', '/other'));
		}
		const modules = [{ name: 'a', routes: ['/z'] }, { name: 'b', routes: ['/z/y'] }] as unknown as CatalogEntry[];
		for (const list of [modules, [...modules].reverse()]) expect(at('/z/y/1', [], cat({ modules: list }))).toMatchObject({ module: 'b', view: 'absent' });
	});

	it('адреса установленного — его собственные, а не версии из каталога', () => {
		const moved = cat({ modules: [{ ...entry, routes: ['/new'] }] });
		const r = row({ state: 'running' });
		expect(at('/hello', [r], moved)).toEqual(page('hello', '/hello'));
		expect(at('/new', [r], moved)).toEqual({ kind: 'none' });
	});

	it('манифест не прочитан — адрес знает каталог, состояние — строка', () => {
		const r = row({ state: 'failed', actions: ['install', 'uninstall'], ...routes() });
		expect(at('/hello/1', [r], cat())).toMatchObject({ kind: 'card', module: 'hello', view: 'failed', row: r });
	});

	it.each(['stopped', 'starting', 'waiting', 'failed', 'outdated'] as const)('%s — карточка с этим состоянием, каталог не нужен', (state) => {
		const r = row({ state });
		expect(at('/hello', [row({ name: 'shoes', state: 'running', ...routes('/engine/shoes') }), r])).toEqual({ kind: 'card', module: 'hello', view: state, row: r });
	});

	it('не установлен, есть в каталоге', () => {
		const gate = at('/hello', [], cat());
		expect(gate).toMatchObject({ kind: 'card', module: 'hello', view: 'absent' });
		expect(gate.kind === 'card' && gate.entry).toBe(entry);
	});

	it('идёт операция: установка нового, удаление и загрузка новой версии установленного', () => {
		expect(at('/hello', [], cat({ operation: op() }))).toMatchObject({ view: 'busy', operation: op(), entry });
		const r = row({ actions: [] });
		expect(at('/hello', [r], cat({ operation: op({ kind: 'uninstall' }) }))).toMatchObject({ view: 'busy', row: r, operation: { kind: 'uninstall' } });
		expect(at('/hello', [r], cat({ operation: op({ kind: 'probe' }) }))).toMatchObject({ view: 'busy' });
	});

	it('операция над другим: состояние своё, операция известна', () => {
		expect(at('/hello', [], cat({ operation: op({ name: 'shoes' }) }))).toMatchObject({ view: 'absent', operation: { name: 'shoes' } });
	});

	it('набор: очередь дойдёт — операция, прерванный или отказавший шаг — нет', () => {
		const set = (state: 'pending' | 'failed', cancellable: boolean) =>
			view(at('/hello', [], cat({ operation: op({ name: 'shoes', cancellable, steps: [{ name: 'hello', kind: 'install', state }] }) })));
		expect(set('pending', true)).toBe('busy');
		expect(set('pending', false)).toBe('absent');
		expect(set('failed', true)).toBe('absent');
	});

	it('операция кончилась между двумя ответами — состояние из строки', () => {
		expect(view(at('/hello', [row({ actions: [] })], cat()))).toBe('stopped');
	});

	it('сторонний: имя — в адресе', () => {
		const foo = (over: Partial<ModuleRow>) => [row({ name: 'x-foo', source: 'thirdParty', ...over })];
		expect(at('/x/x-foo/a/b', foo({ state: 'running', ...routes() }))).toEqual(page('x-foo', '/x/x-foo'));
		expect(view(at('/x/x-foo', foo({ state: 'failed' })))).toBe('failed');
		expect(at('/x/x-foo', [], cat({ external: [external] }))).toMatchObject({ view: 'absent', external });
		expect(view(at('/x/x-foo', [], cat({ operation: op({ name: 'x-foo' }) })))).toBe('busy');
	});
});

describe('ответа нет', () => {
	const boom = new Error('нет ответа');

	it('ещё не прочитано — ни страницы, ни карточки', () => {
		expect(gateFor('/hello', got<ModuleRow[]>(null), unasked)).toEqual({ kind: 'wait' });
		expect(gateFor('/hello', got<ModuleRow[]>([]), got<CatalogView>(null))).toEqual({ kind: 'wait' });
	});

	it('отказ — отказ, а не «не установлен»; прежний каталог не в счёт', () => {
		expect(gateFor('/hello', got<ModuleRow[]>(null, boom), unasked)).toEqual({ kind: 'error', error: boom });
		expect(gateFor('/hello', got([row()], boom), unasked)).toEqual({ kind: 'error', error: boom });
		expect(gateFor('/hello', got<ModuleRow[]>([]), got<CatalogView>(null, boom))).toEqual({ kind: 'error', error: boom });
		expect(gateFor('/hello', got<ModuleRow[]>([]), got(cat({ operation: op() }), boom))).toEqual({ kind: 'error', error: boom });
	});

	it('отказ перечитывания открытую страницу не снимает', () => {
		expect(gateFor('/hello', got([row({ state: 'running' })], boom), unasked)).toEqual(page('hello', '/hello'));
	});

	it('списка нет у самого ядра: ещё не спрашивало — ждём, спросило и не вышло — отказ с причиной', () => {
		for (const path of ['/hello', '/no-such', '/x/x-foo']) {
			expect(at(path, [], unlisted(null)), path).toEqual({ kind: 'wait' });
			const gate = at(path, [], unlisted('нет связи'));
			expect(gate, path).toMatchObject({ kind: 'error', unlisted: true });
			expect(gate.kind === 'error' && failure(gate.error), path).toEqual({ reason: m.components_gate_unlisted(), details: 'нет связи' });
		}
		// Об установленном известно и без списка.
		expect(view(at('/hello', [row({ actions: [] })], unlisted('нет связи')))).toBe('stopped');
	});

	it('не обновился список, полученный раньше, — он в силе', () => {
		const stale = cat({ catalogError: { code: 'download_failed', message: 'm' } });
		expect([view(at('/hello', [], stale)), view(at('/no-such', [], stale))]).toEqual(['absent', 'none']);
	});

	it('конец входа — не отказ: после нового входа ждут ответа', () => {
		const lost = new ApiError('session_expired', 'm', 401);
		expect(gateFor('/hello', got<ModuleRow[]>(null, lost), unasked)).toEqual({ kind: 'wait' });
		expect(gateFor('/hello', got<ModuleRow[]>([]), got(cat(), new DOMException('', 'AbortError')))).toEqual({ kind: 'wait' });
	});
});
