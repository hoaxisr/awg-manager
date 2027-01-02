import type { CatalogEntry, CatalogExternal, CatalogView, L10n, ModuleRow, Operation, Pending } from '$lib/api/coreModules';

export const both = (s: string): L10n => ({ ru: s, en: s });

/** Работающий компонент каталога; действия — как у ядра в этом состоянии. */
export function row(name: string, over: Partial<ModuleRow> = {}): ModuleRow {
	return {
		name,
		version: '3.0.0',
		source: 'catalog',
		title: both(name),
		description: both(''),
		state: 'running',
		actions: ['stop', 'install', 'uninstall'],
		menu: [],
		ui: { routes: [] },
		...over,
	};
}

export function entry(name: string, over: Partial<CatalogEntry> = {}): CatalogEntry {
	return {
		name,
		title: both(name),
		description: both(''),
		requires: [],
		group: 'rules',
		routes: [],
		version: '3.0.0',
		update: false,
		size: 100,
		unpackedSize: 1000,
		diskBytes: 1000,
		installed: false,
		...over,
	};
}

/** Установленный движок и движок каталога. */
export const engineRow = (name: string, title = name, over: Partial<ModuleRow> = {}) =>
	row(name, { title: both(title), exclusive: { group: 'routing' }, ...over });
export const engineEntry = (name: string, title = name, over: Partial<CatalogEntry> = {}) =>
	entry(name, { title: both(title), exclusive: 'routing', ...over });

export function external(name: string, over: Partial<CatalogExternal> = {}): CatalogExternal {
	return {
		name,
		title: both(name),
		description: both(''),
		group: 'servers',
		author: 'Ivan',
		url: `https://example.org/${name}`,
		installed: false,
		...over,
	};
}

export function catalog(over: Partial<CatalogView> = {}): CatalogView {
	return {
		modules: [],
		external: [],
		receivedAt: null,
		catalogError: null,
		operation: null,
		errors: {},
		pending: null,
		probeError: null,
		freeBytes: 10_000,
		reserveBytes: 0,
		installed: {},
		...over,
	};
}

/** Набор; имя и вид операции — у идущего шага. */
export function applying(steps: Operation['steps'], over: Partial<Operation> = {}): Operation {
	const now = steps.find((s) => s.state === 'running') ?? steps[0];
	return { id: 1, name: now.name, kind: now.kind, cancellable: true, steps, ...over };
}

/** Одиночная операция: шагов у неё нет. */
export function single(name: string | null, kind: Operation['kind']): Operation {
	return { id: 1, name, kind, cancellable: false, steps: [] };
}

export const SHA = 'a'.repeat(64);

/** Место установленного; замена версии освобождает столько же, если не сказано иное. */
export const takes = (diskBytes: number, replacedBytes = diskBytes) => ({ diskBytes, replacedBytes });

/** Скачанный сторонний. */
export const pending = (over: Partial<Pending> = {}): Pending => ({
	name: 'x-foo',
	author: 'Ivan',
	version: '0.5',
	title: both('Foo'),
	source: 'https://example.org/foo.tar.zst',
	sha256: SHA,
	capabilities: ['tunnels.read', 'ndms.write', 'future.right'],
	public: [],
	reads: [],
	shares: [],
	requires: { modules: [], kmod: false },
	missing: [],
	size: 2 * 1024 * 1024,
	unpackedSize: 5 * 1024 * 1024,
	diskBytes: 5 * 1024 * 1024,
	same: false,
	...over,
});
