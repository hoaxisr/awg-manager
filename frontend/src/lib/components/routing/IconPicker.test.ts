import { createRawSnippet } from 'svelte';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import IconPicker from './IconPicker.svelte';
import * as registry from './iconRegistry';

const NAMES = ['orz3.Color!My_Plex', ...Array.from({ length: 40 }, (_, i) => `dashboard.svg!plex-${i}`)];

async function picker(onchange = vi.fn()) {
	render(IconPicker, { value: 'zap', onchange, children: createRawSnippet(() => ({ render: () => '<i></i>' })) });
	await fireEvent.click(screen.getByRole('button', { name: 'Выбрать значок' }));
	return onchange;
}
const search = (value: string) => fireEvent.input(screen.getByRole('searchbox'), { target: { value } });
const catalog = () => [...screen.getByRole('group', { name: 'Каталог' }).querySelectorAll('button[aria-pressed]')].map((x) => x.getAttribute('aria-label'));

beforeEach(() => vi.restoreAllMocks());

describe('icon picker', () => {
	// Мутации: читать список сразу; порядок списка как есть; `limit` не растёт или не сбрасывается → красный.
	it('the catalog is read only for a search: names that begin with the word first, by pages', async () => {
		const load = vi.spyOn(registry, 'loadRegistry').mockResolvedValue(NAMES);
		const onchange = await picker();
		expect([load.mock.calls.length, screen.queryByRole('group', { name: 'Каталог' })]).toEqual([0, null]);
		await search('plex');
		await waitFor(() => expect(catalog()).toHaveLength(36));
		expect(catalog()[0]).toBe('plex-0');
		await fireEvent.click(screen.getByRole('button', { name: 'Показать ещё' }));
		expect([catalog().length, catalog().at(-1)]).toEqual([41, 'My_Plex']);
		expect(screen.queryByRole('button', { name: 'Показать ещё' })).toBeNull();
		await search('ple');
		expect(catalog()).toHaveLength(36);
		await fireEvent.click(screen.getByRole('button', { name: 'plex-1' }));
		expect(onchange).toHaveBeenCalledWith('dashboard.svg!plex-1');
		await search('my plex');
		expect(catalog()).toEqual(['My_Plex']);
	});

	// Мутация: неудачу не показать или не дать повторить → красный.
	it('no catalog: its own icons stay, and it can be asked again', async () => {
		const load = vi.spyOn(registry, 'loadRegistry').mockRejectedValueOnce(new Error('chunk'));
		load.mockResolvedValue(NAMES);
		await picker();
		await search('plex');
		await waitFor(() => expect(screen.getByText(/Каталог не загрузился/)).toBeTruthy());
		await fireEvent.click(screen.getByRole('button', { name: 'Повторить' }));
		await waitFor(() => expect(catalog()).toHaveLength(36));
	});

	// Мутации: не отсеивать свои или те, у кого нет адреса → красный.
	it('the list that ships with the panel: thousands of names, none it draws itself', async () => {
		const names = await registry.loadRegistry();
		expect(names.length).toBeGreaterThan(13_000);
		expect(names.filter((x) => x === 'Netflix' || x.startsWith('blackmatrix7.!'))).toEqual([]);
		expect(registry.findInRegistry(names, 'home assistant')).toContain('dashboard.svg!home-assistant');
	});
});
