import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { PublicationRow, Publications } from '$lib/api/externalAccess';

const api = vi.hoisted(() => ({ listPorts: vi.fn(), listPublications: vi.fn(), applyPublications: vi.fn() }));
vi.mock('$lib/api/externalAccess', () => api);
vi.mock('$lib/api/listen', () => ({ getListen: async () => ({ addresses: [] }) }));
vi.mock('$lib/api/coreModules', () => ({ listModules: async () => [], getCatalog: vi.fn() }));

import { invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';
import ExternalAccess from './ExternalAccess.svelte';
import { AccessState } from './state.svelte';

const GONE = { code: 'drifted', message: 'запись в роутере удалили или изменили' };
const name = (n: string, over: Partial<PublicationRow> = {}): PublicationRow => ({
	name: n,
	fqdn: `${n}.example.keenetic.pro`,
	state: 'applied',
	routes: [{ pathPrefix: '/', module: n, running: true }],
	...over,
});
const broken = (n: string) => name(n, { state: 'not_applied', reason: GONE });
const pubs = (panel: PublicationRow, ...items: PublicationRow[]): Publications => ({
	keendns: { configured: true, name: 'example.keenetic.pro' },
	panel,
	items,
	foreign: [],
});

const settled = () => new Promise((r) => setTimeout(r));
/** Строка по началу адреса: состояние и действия. */
const row = (n: string) => {
	const r = screen.getAllByRole('row').find((x) => x.textContent?.includes(`${n}.`))!;
	const [state, action] = within(r).getAllByRole('cell').slice(-2);
	const links = within(action).getAllByRole<HTMLButtonElement>('button');
	return { state: state.textContent?.replace(/\s+/g, ' ').trim(), links, names: links.map((l) => l.textContent), off: links.map((l) => l.disabled) };
};

let stop: () => void;
async function show(p: Publications) {
	api.listPublications.mockResolvedValue(p);
	const state = new AccessState();
	render(ExternalAccess, { props: { state } });
	stop = state.start();
	await settled();
}
beforeEach(() => api.listPorts.mockResolvedValue([]));
afterEach(() => {
	stop();
	Object.values(api).forEach((fn) => fn.mockReset());
});

it('one press checks every broken name and leaves the others alone', async () => {
	const stopped = name('files', { routes: [{ pathPrefix: '/', module: 'files', running: false }] });
	await show(pubs(broken('awgm'), broken('vless'), stopped));
	expect(row('vless').names).toEqual(['Повторить', 'Отключить']);
	expect(row('files').names).toEqual(['Отключить']);

	let done!: () => void;
	api.applyPublications.mockReturnValue(new Promise<void>((r) => (done = r)));
	await fireEvent.click(row('awgm').links[0]);
	await fireEvent.click(row('vless').links[0]);
	expect(api.applyPublications).toHaveBeenCalledTimes(1);
	for (const n of ['awgm', 'vless']) {
		expect(row(n).state).toBe('Проверяем…');
		expect(row(n).off).toEqual([true, true]);
	}
	expect(row('files').state).toBe('Не работает Компонент остановлен.');
	expect(row('files').off).toEqual([false]);

	// Прежняя причина не мелькает, пока список перечитывается.
	let read!: (p: Publications) => void;
	api.listPublications.mockReturnValue(new Promise<Publications>((r) => (read = r)));
	done();
	await settled();
	expect(row('awgm').state).toBe('Проверяем…');
	read(pubs(name('awgm', { state: 'not_applied', reason: { code: 'router', message: 'ndms: boom' } }), name('vless'), stopped));
	await settled();
	expect(row('awgm').state).toBe('Не работает Роутер отказал или не ответил. Подробностиndms: boom');
	expect(row('awgm').off).toEqual([false, false]);
	expect(row('vless').state).toBe('Работает');
	expect(row('vless').names).toEqual(['Отключить']);
});

it.each([
	['awgm', 'Панель AWG Manager'],
	['vless', 'Домены KeenDNS'],
])('a refused request is told where it was pressed: %s', async (pressed, title) => {
	await show(pubs(broken('awgm'), broken('vless')));
	api.applyPublications.mockRejectedValueOnce(new Error('ядро перезапускается'));
	await fireEvent.click(row(pressed).links[0]);
	await settled();
	const alert = screen.getByRole('alert');
	expect(alert.textContent).toContain('Не выполнено: ядро перезапускается');
	expect(within(alert.closest('section')!).getByRole('heading').textContent).toBe(title);
	expect(row(pressed).state).toBe('Не работает Запись в роутере удалили или изменили.');

	// Удачный повтор отказ убирает.
	api.listPublications.mockResolvedValue(pubs(name('awgm'), name('vless')));
	await fireEvent.click(row(pressed).links[0]);
	await settled();
	expect(screen.queryByRole('alert')).toBeNull();
	expect(row(pressed).state).toBe('Работает');
});

it('a refusal goes away when the names recover without a retry', async () => {
	await show(pubs(broken('awgm'), broken('vless')));
	api.applyPublications.mockRejectedValueOnce(new Error('ядро перезапускается'));
	await fireEvent.click(row('vless').links[0]);
	await settled();
	expect(screen.getByRole('alert')).toBeTruthy();
	api.listPublications.mockResolvedValue(pubs(broken('awgm'), name('vless')));
	invalidateResource('publications');
	await new Promise((r) => setTimeout(r, LISTENER_COALESCE_MS + 20));
	expect(row('vless').state).toBe('Работает');
	expect(screen.queryByRole('alert')).toBeNull();
});
