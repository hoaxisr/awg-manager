import type { CatalogEntry, CatalogView, L10n, ModuleRow, Operation } from '$lib/api/coreModules';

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
		size: 100,
		unpackedSize: 1000,
		diskBytes: 1000,
		installed: false,
		...over,
	};
}

export function catalog(over: Partial<CatalogView> = {}): CatalogView {
	return {
		modules: [],
		operation: null,
		errors: {},
		pending: null,
		probeError: null,
		freeBytes: 10_000,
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
