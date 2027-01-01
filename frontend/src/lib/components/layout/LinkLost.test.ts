import { afterEach, expect, it, vi } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import type { CoreUpdate } from '$lib/api/coreUpdate';
import { coreUpdate } from '$lib/stores/coreUpdate';
import { link, mismatch, restarting } from '$lib/stores/link';
import LinkLost from './LinkLost.svelte';

const api = vi.hoisted(() => ({ getUpdate: vi.fn() }));
vi.mock('$lib/api/coreUpdate', () => api);

afterEach(() => {
	cleanup();
	link.set('up');
	mismatch.set(null);
	restarting.set(false);
});

const bars = () => [...screen.getByRole('alert').children].map((p) => p.textContent);

// Мутации: полоса при `up`; без полосы версий; версии местами → красный.
it('shows a bar for a lost link and for a version mismatch', async () => {
	render(LinkLost);
	expect(bars()).toEqual([]);
	link.set('down');
	await tick();
	expect(bars()).toEqual(['Нет связи с AWG Manager']);
	mismatch.set({ shell: '3.0.0', core: '3.0.1' });
	link.set('up');
	await tick();
	expect(bars()).toEqual(['Панель версии 3.0.0 не подходит к AWG Manager 3.0.1: переустановите пакет']);
});

// Мутации: полоса и при запрошенном перезапуске; перезапуск прячет и полосу версий → красный.
it('hides the lost link while a requested restart lasts', async () => {
	link.set('down');
	restarting.set(true);
	mismatch.set({ shell: '3.0.0', core: '3.0.1' });
	render(LinkLost);
	expect(bars()).toEqual(['Панель версии 3.0.0 не подходит к AWG Manager 3.0.1: переустановите пакет']);
	mismatch.set(null);
	restarting.set(false);
	await tick();
	expect(bars()).toEqual(['Нет связи с AWG Manager']);
});

// Мутации: «нет связи» и во время установки; установкой назван любой шаг → красный.
it('names the installation that took the link down', async () => {
	const at = (step: string) => ({ operation: { version: '3.0.1', step, done: 0, total: 0 } }) as CoreUpdate;
	api.getUpdate.mockResolvedValue(at('install'));
	render(LinkLost);
	await coreUpdate.refetch();
	link.set('down');
	await tick();
	expect(bars()).toEqual(['Устанавливается 3.0.1. Панель перезапустится сама.']);
	coreUpdate.patch(() => at('verify'));
	await tick();
	expect(bars()).toEqual(['Нет связи с AWG Manager']);
});
