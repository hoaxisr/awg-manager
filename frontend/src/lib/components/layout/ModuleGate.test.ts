import { fireEvent, render, screen } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/core';
import type { CatalogView, ModuleError, ModuleRow } from '$lib/api/coreModules';
import { applying, both, catalog, entry, external, row, single } from '$lib/components/updates/fixtures.test-helper';
import { locale, m } from '$lib/i18n';
import { gateFor } from '$lib/shell/gate';
import { catalog as catalogStore } from '$lib/stores/moduleCatalog';
import { modules as modulesStore } from '$lib/stores/modules';

const h = vi.hoisted(() => {
	const stream: Record<string, (data: unknown) => void> = {};
	return {
		api: {
			listModules: vi.fn(),
			getCatalog: vi.fn(),
			installModule: vi.fn(),
			uninstallModule: vi.fn(),
			moduleAction: vi.fn(),
		},
		goto: vi.fn(),
		fetch: vi.fn(),
		stream,
	};
});
vi.mock('$lib/api/coreModules', async (real) => ({ ...(await real()), ...h.api }));
vi.mock('$lib/api/events', () => ({
	onStream: (name: string, fn: (data: unknown) => void) => {
		h.stream[name] = fn;
		return () => delete h.stream[name];
	},
}));
vi.mock('$app/navigation', () => ({ goto: h.goto }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://router/hello') }) };
});

import { takeHanded } from '$lib/components/updates/thirdPartyUpload.svelte';
import ModuleGate from './ModuleGate.svelte';

const settled = () => new Promise((r) => setTimeout(r));
const hello = (over: Partial<ModuleRow> = {}) => row('hello', { title: both('Заметка'), description: both('Пишет заметку'), ...over });

/** Карточка — та, что решает настоящий гард по этим ответам. */
async function show(list: ModuleRow[], cat: Partial<CatalogView> = {}) {
	const view = catalog({ modules: [entry('hello', { title: both('Заметка'), diskBytes: 2 * 1024 * 1024 })], ...cat });
	h.api.listModules.mockResolvedValue(list);
	h.api.getCatalog.mockResolvedValue(view);
	const got = <T>(data: T) => ({ current: { data, error: null } });
	const gate = gateFor('/hello', got(list), got(view));
	if (gate.kind !== 'card') throw new Error(gate.kind);
	const card = render(ModuleGate, { props: { gate } });
	await settled();
	return card;
}
const text = () => document.body.textContent!.replace(/\s+/g, ' ');
const buttons = () => screen.queryAllByRole('button').map((b) => b.textContent!.trim());
const button = (name: string) => screen.getAllByRole<HTMLButtonElement>('button', { name }).at(-1)!;
const status = () => screen.getByRole('status').textContent;
const click = async (name: string) => {
	await fireEvent.click(button(name));
	await settled();
};
const primary = () => Array.from(document.querySelectorAll('.variant-primary'), (b) => b.textContent!.trim());

beforeEach(() => {
	for (const fn of [h.api.installModule, h.api.uninstallModule, h.api.moduleAction]) fn.mockResolvedValue(undefined);
	h.fetch.mockResolvedValue(new Response('[]'));
	vi.stubGlobal('fetch', h.fetch);
});
afterEach(() => {
	for (const fn of [...Object.values(h.api), h.goto, h.fetch]) fn.mockReset();
	modulesStore.applyMutationResponse(null as never);
	catalogStore.applyMutationResponse(null as never);
	locale.set('ru');
	localStorage.clear();
	vi.unstubAllGlobals();
});

it('module_gate_actions_only_from_core', async () => {
	await show([hello({ state: 'failed', actions: [] })]);
	expect(status()).toBe(m.components_state_failed());
	expect(buttons()).toEqual([]);
});

describe('module_gate_rows', () => {
	it.each<[string, Partial<ModuleRow>, () => string, string[], string[]]>([
		['stopped', { state: 'stopped', actions: ['start', 'reset', 'uninstall'] }, m.components_state_stopped, ['Запустить', 'Сбросить настройки', 'Удалить'], ['Запустить']],
		['starting', { state: 'starting', actions: ['stop', 'uninstall'] }, m.components_state_starting, ['Остановить', 'Удалить'], []],
		['waiting', { state: 'waiting', actions: ['stop', 'reset'], waitingFor: { kind: 'module', id: 'hello' } }, () => 'Ждёт: Заметка', ['Остановить', 'Сбросить настройки'], []],
		['failed', { state: 'failed', actions: ['start', 'install'] }, m.components_state_failed, ['Запустить', 'Переустановить'], ['Запустить']],
		['outdated, есть в списке', { state: 'outdated', actions: ['install', 'uninstall'] }, m.components_state_outdated, ['Обновить', 'Удалить'], ['Обновить']],
		['outdated, нет в списке', { state: 'outdated', actions: ['uninstall'], reason: { code: 'not_in_release', message: 'компонента нет в списке с сервера' } }, () => 'Компонента нет в списке с сервера', ['Удалить'], []],
	])('%s', async (_, over, said, labels, main) => {
		await show([hello(over)]);
		expect(screen.getByRole('heading', { name: 'Заметка' })).toBeTruthy();
		expect(text()).toContain('Пишет заметку');
		expect(status()).toBe(said());
		expect(buttons()).toEqual(labels);
		expect(primary()).toEqual(main);
		expect(text().includes(m.components_gate_outdated())).toBe(over.actions![0] === 'install');
		// Причина, ставшая строкой состояния, второй раз не пишется.
		if (over.reason) expect(text().split(said())).toHaveLength(2);
	});

	it('absent: размер и «Установить»', async () => {
		await show([]);
		expect(status()).toBe(m.components_mark_absent());
		expect(text()).toContain('Занимает 2 МБ.');
		expect(primary()).toEqual(['Установить']);
		await click('Установить');
		expect(h.api.installModule).toHaveBeenCalledWith('hello');
		expect(h.goto).not.toHaveBeenCalled();
	});

	it('absent, нужен более новый AWG Manager: строка вместо кнопки', async () => {
		await show([], { modules: [entry('hello', { needsCore: '4.0.0' })] });
		expect(text()).toContain('Нужен AWG Manager 4.0.0');
		expect(screen.getByRole('link', { name: 'AWG Manager 4.0.0' }).getAttribute('href')).toBe('/updates#core');
		expect(buttons()).toEqual([]);
	});

	it('остановлен, а вышла новее — «Обновить», а не «Переустановить»', async () => {
		await show([hello({ state: 'failed', actions: ['start', 'install'], update: true })]);
		expect(buttons()).toEqual(['Запустить', 'Обновить']);
	});

	it('стоит новее списка — «Переустановить» спрашивает и называет обе версии', async () => {
		await show([hello({ state: 'failed', version: '1.10.0', actions: ['install'] })], { modules: [entry('hello', { version: '1.9.0' })] });
		await click('Переустановить');
		expect(text()).toContain('Стоит 1.10.0, а в списке — более старая 1.9.0');
		expect(h.api.installModule).not.toHaveBeenCalled();
		await click('Переустановить');
		expect(h.api.installModule).toHaveBeenCalledExactlyOnceWith('hello');
	});

	it('absent, сторонний из списка: только ссылка на «Обновления»', async () => {
		await show([], { modules: [entry('shoes')], external: [external('hello')] });
		expect(screen.getByRole('button', { name: 'Установить' }).getAttribute('href')).toBe('/updates');
		expect(text()).toContain(m.components_third_party());
		expect(text()).toContain(m.components_gate_external());
	});

	it('busy: ход из потока, без кнопок', async () => {
		await show([], { operation: single('hello', 'install') });
		expect(status()).toBe(m.components_state_installing());
		expect(text()).toContain(m.components_leave_install());
		h.stream['modules:progress']({ name: 'hello', step: 'unpack', done: 0, total: 0 });
		flushSync();
		expect(status()).toBe(m.components_progress_unpack());
		h.stream['modules:progress']({ name: 'shoes', step: 'verify', done: 0, total: 0 });
		flushSync();
		expect(status()).toBe(m.components_state_installing());
		expect(buttons()).toEqual([]);
	});

	it('busy: удаление, очередь в наборе и загрузка новой версии стороннего', async () => {
		const removed = await show([hello({ state: 'stopped', actions: [] })], { operation: single('hello', 'uninstall') });
		expect(status()).toBe(m.components_state_removing());
		expect(text()).toContain(m.components_leave_removal());
		removed.unmount();
		const queued = await show([], {
			operation: applying([
				{ name: 'shoes', kind: 'install', state: 'running' },
				{ name: 'hello', kind: 'install', state: 'pending' },
			]),
		});
		expect(status()).toBe(m.components_state_queued());
		queued.unmount();
		await show([hello({ state: 'outdated', actions: [], source: 'thirdParty' })], { operation: single('hello', 'probe') });
		expect(status()).toBe(m.components_third_probing());
		h.stream['modules:progress']({ name: null, step: 'download', done: 1024 * 1024, total: 0 });
		flushSync();
		expect(status()).toBe(m.components_progress_downloaded({ done: '1' }));
	});

	it('unknown — тот же вид, что у несуществующей страницы', async () => {
		await show([], { modules: [entry('shoes')] });
		expect(screen.getByRole('heading', { name: m.page_not_found() })).toBeTruthy();
		expect(screen.getByRole('link', { name: m.page_to_overview() }).getAttribute('href')).toBe('/');
	});
});

describe('чего ждёт', () => {
	const waiting = (kind: string, id: string) => show([hello({ state: 'waiting', waitingFor: { kind, id } })]);

	it('интерфейс', async () => {
		await waiting('iface', 'Wireguard2');
		expect(status()).toBe('Ждёт: интерфейс Wireguard2');
		expect(h.fetch).not.toHaveBeenCalled();
	});

	it('туннель — по имени', async () => {
		h.fetch.mockResolvedValue(new Response(JSON.stringify([{ id: 'abc', name: 'Дом' }])));
		await waiting('tunnel', 'abc');
		await settled();
		expect(h.fetch.mock.calls[0][0]).toBe('/api/tunnels');
		expect(status()).toBe('Ждёт: туннель «Дом»');
	});

	it('туннель, имя которого не прочитано, — по номеру', async () => {
		h.fetch.mockRejectedValue(new Error('нет связи'));
		await waiting('tunnel', 'abc');
		expect(status()).toBe('Ждёт: туннель «abc»');
	});
});

it('журнал под раскрытием, причина повреждённых файлов — тоже', async () => {
	await show([hello({ state: 'failed', reason: { code: 'files_damaged', message: 'файлы повреждены: x' }, hookless: true, stderrTail: ['раз', 'два'] })]);
	expect(status()).toBe(m.components_state_broken());
	const folded = Array.from(document.querySelectorAll('details'), (d) => [d.open, d.textContent!.replace(/\s+/g, ' ').trim()]);
	expect(folded).toEqual([
		[false, 'Подробностифайлы повреждены: x'],
		[false, 'Последние строки вывода раз два'],
	]);
});

it('идущая операция гасит установку и удаление, но не запуск, и говорит почему', async () => {
	const stopped = await show([hello({ state: 'stopped', actions: ['start', 'install', 'uninstall'] })], { operation: single('shoes', 'install') });
	expect(['Запустить', 'Переустановить', 'Удалить'].map((n) => button(n).disabled)).toEqual([false, true, true]);
	expect(text()).toContain(m.components_gate_operating());
	stopped.unmount();
	await show([], { operation: single('shoes', 'install') });
	expect(button('Установить').disabled).toBe(true);
	expect(text()).toContain(m.components_gate_operating());
});

it('удаление — после подтверждения и с выбранными настройками', async () => {
	await show([hello({ state: 'stopped', actions: ['uninstall'] })]);
	await click('Удалить');
	expect(h.api.uninstallModule).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByRole('checkbox'));
	await click('Удалить');
	expect(h.api.uninstallModule).toHaveBeenCalledWith('hello', 'delete');
});

it('отказ ядра виден на карточке', async () => {
	h.api.installModule.mockRejectedValue(new ApiError('unavailable', 'занято', 503));
	await show([]);
	await click('Установить');
	expect(text()).toContain(m.components_fail_unavailable());
});

it('прошлый отказ установки — без второй «Повторить» рядом с «Установить»', async () => {
	const errors: Record<string, ModuleError> = { hello: { kind: 'install', code: 'no_space', message: 'мало' } };
	await show([], { errors });
	expect(text()).toContain('Не удалось установить «Заметка»: мало места.');
	expect(buttons()).toEqual(['Установить']);
});

it('прошлый отказ удаления — с «Повторить» и «Удалить всё равно»', async () => {
	const errors: Record<string, ModuleError> = { hello: { kind: 'uninstall', force: true, settings: 'keep', code: 'hook_failed', message: 'x' } };
	await show([hello({ state: 'stopped', actions: ['uninstall'] })], { errors });
	expect(buttons()).toEqual(['Повторить', 'Удалить всё равно', 'Удалить']);
});

it.each([
	['есть скачанное', { pending: {} as CatalogView['pending'] }, 1],
	['скачивать нечего', {}, 0],
])('обновление стороннего уводит за подтверждением: %s', async (_, after, went) => {
	await show([hello({ state: 'outdated', source: 'thirdParty', actions: ['install'] })]);
	h.api.getCatalog.mockResolvedValue(catalog(after));
	await click('Обновить');
	expect(h.goto.mock.calls).toEqual(went ? [['/updates']] : []);
});

it('сторонний без ссылки: вместо «Обновить» — файл, он уезжает на «Обновления»', async () => {
	await show([hello({ state: 'outdated', source: 'thirdParty', actions: ['install'] })], {
		installed: { hello: { diskBytes: 1, replacedBytes: 1, relink: true } },
	});
	expect(buttons()).toEqual(['Обновить из файла']);
	const file = new File(['x'], 'hello.tar.zst');
	await fireEvent.change(screen.getByTestId('component-update-file'), { target: { files: [file] } });
	expect(takeHanded()).toBe(file);
	expect(h.goto.mock.calls).toEqual([['/updates']]);
});

it('module_gate_i18n', async () => {
	locale.set('en');
	await show([hello({ state: 'waiting', actions: ['stop'], waitingFor: { kind: 'iface', id: 'Wireguard2' } })]);
	expect(status()).toBe('Waiting for: interface Wireguard2');
	expect(buttons()).toEqual(['Stop']);
	locale.set('ru');
	flushSync();
	expect(status()).toBe('Ждёт: интерфейс Wireguard2');
	expect(buttons()).toEqual(['Остановить']);
});
