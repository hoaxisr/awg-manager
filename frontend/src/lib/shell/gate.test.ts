import { describe, expect, it } from 'vitest';
import { ApiError } from '$lib/api/core';
import type { CatalogEntry, CatalogExternal, CatalogView, ModuleRow, Operation } from '$lib/api/coreModules';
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
	...over,
});
const op = (over: Partial<Operation> = {}): Operation => ({ id: 1, name: 'hello', kind: 'install', cancellable: false, steps: [], ...over });
const entry = { name: 'hello', installed: false } as CatalogEntry;
const external = { name: 'x-foo', url: 'https://e/x' } as CatalogExternal;
const cat = (over: Partial<CatalogView> = {}) =>
	({ modules: [{ name: 'shoes' }, entry], external: [], operation: null, ...over }) as unknown as CatalogView;

/** Обращение к источнику, без которого решают, — ошибка. */
const unasked = {
	get current(): never {
		throw new Error('лишний запрос');
	},
};
const got = <T>(data: T | null, error: unknown = null) => ({ current: { data, error } });
const at = (path: string, rows: ModuleRow[], catalog?: CatalogView) => gateFor(path, got(rows), catalog ? got(catalog) : unasked);
const view = (gate: Gate) => (gate.kind === 'card' ? gate.view : gate.kind);

describe('gate_table', () => {
	it('страница ядра — сразу, без вопросов ядру', () => {
		for (const path of ['/', '/tunnels', '/updates', '/hello-world', '/no-such'])
			expect(gateFor(path, unasked, unasked)).toEqual({ kind: 'page' });
	});

	it('работает — страница, и на вложенном адресе; каталог не нужен и во время операции', () => {
		expect(at('/hello', [row({ state: 'running' })])).toEqual({ kind: 'page' });
		expect(at('/hello/sub', [row({ state: 'running', actions: [] })])).toEqual({ kind: 'page' });
	});

	it.each(['stopped', 'starting', 'waiting', 'failed', 'outdated'] as const)('%s — карточка с этим состоянием, каталог не нужен', (state) => {
		const r = row({ state });
		expect(at('/hello', [row({ name: 'shoes', state: 'running' }), r])).toEqual({ kind: 'card', module: 'hello', view: state, row: r });
	});

	// Мутация: нет манифеста в таблице адресов → вместо карточки страница.
	it('/backup без компонента — карточка «не установлен»', () => {
		const gate = at('/backup', [], cat({ modules: [{ name: 'backup' } as CatalogEntry] }));
		expect([view(gate), gate.kind === 'card' && gate.module]).toEqual(['absent', 'backup']);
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

	it('сторонний: по той же таблице, а кого нет нигде — такой страницы нет', () => {
		const foo = (over: Partial<ModuleRow>) => [row({ name: 'x-foo', source: 'thirdParty', ...over })];
		expect(at('/x/x-foo/a/b', foo({ state: 'running' }))).toEqual({ kind: 'page' });
		expect(view(at('/x/x-foo', foo({ state: 'failed' })))).toBe('failed');
		expect(at('/x/x-foo', [], cat({ external: [external] }))).toMatchObject({ view: 'absent', external });
		expect(view(at('/x/x-foo', [], cat({ operation: op({ name: 'x-foo' }) })))).toBe('busy');
		expect(at('/x/x-foo', [], cat())).toMatchObject({ kind: 'card', module: 'x-foo', view: 'unknown' });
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
		expect(gateFor('/hello', got([row({ state: 'running' })], boom), unasked)).toEqual({ kind: 'page' });
	});

	it('ядро не прочитало каталог выпуска — отказ, а не «нет такой страницы»', () => {
		const empty = cat({ modules: [] });
		expect(view(at('/hello', [], empty))).toBe('error');
		expect(view(at('/hello', [row({ actions: [] })], empty))).toBe('stopped');
	});

	it('конец входа — не отказ: после нового входа ждут ответа', () => {
		const lost = new ApiError('session_expired', 'm', 401);
		expect(gateFor('/hello', got<ModuleRow[]>(null, lost), unasked)).toEqual({ kind: 'wait' });
		expect(gateFor('/hello', got<ModuleRow[]>([]), got(cat(), new DOMException('', 'AbortError')))).toEqual({ kind: 'wait' });
	});
});
