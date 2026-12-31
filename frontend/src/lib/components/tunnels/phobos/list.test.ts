// Список и «Обзор»: вставший PhobosWG виден на строке; без его туннелей компонент не спрашивают.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { Tunnel } from '$lib/api/tunnels';
import { tunnel } from '$lib/test-utils/tunnel';
import { moduleRow, router, row, state } from './router.test-helper';

const h = await vi.hoisted(async () => {
	const { writable } = await import('svelte/store');
	return { list: writable({ data: null as unknown, status: 'fresh', error: null }) };
});
vi.mock('$lib/stores/tunnels', () => ({ tunnels: { subscribe: h.list.subscribe, refetch: async () => {} } }));
vi.mock('$lib/api/events', async () => (await import('$lib/stores/fakeStream')).eventsMock);

import TunnelsCard from '$lib/components/overview/TunnelsCard.svelte';
import { modules } from '$lib/stores/modules';

const phobos = (over: Partial<Tunnel> = {}) => tunnel({ id: 't-aaaaaa', state: 'starting', createdBy: 'phobos', relayPort: 13255, ...over });

function open(t: Tunnel, module = moduleRow()) {
	const api = router({ 'GET /api/modules': [module], 'GET /api/m/phobos/state': state([row({ state: 'error' })]) });
	modules.applyMutationResponse([module]);
	h.list.set({ data: [t], status: 'fresh', error: null });
	render(TunnelsCard);
	return api;
}

beforeEach(() => vi.clearAllMocks());

describe('строка туннеля PhobosWG', () => {
	// Мутация: читать состояние и без туннелей PhobosWG → красный.
	it('без туннелей PhobosWG запроса к компоненту нет', async () => {
		const api = open(tunnel());
		await new Promise((done) => setTimeout(done));
		expect(api.calls('/api/m/phobos')).toEqual([]);
	});

	// Мутация: оставить состояние ядра → красный.
	it('движок встал — не «Подключается», а ссылка на карточку', async () => {
		open(phobos());
		const link = await screen.findByRole('link', { name: m.m_phobos_link_broken() });
		expect(link.getAttribute('href')).toBe('/tunnels/t-aaaaaa?tab=obfuscation');
		expect(screen.queryByText(m.tunnel_state_connecting())).toBeNull();
	});

	// Мутация: не смотреть на компонент → красный.
	it('компонент остановлен — туннель не работает', async () => {
		const api = open(phobos(), moduleRow('failed'));
		expect(await screen.findByText(m.m_phobos_state_broken())).toBeTruthy();
		expect(api.calls('/api/m/phobos')).toEqual([]);
	});

	// Мутация: говорить и о выключенном туннеле → красный.
	it('выключенный туннель — просто выключен', async () => {
		const api = open(phobos({ enabled: false, state: 'stopped' }));
		await new Promise((done) => setTimeout(done));
		expect(screen.queryByRole('link', { name: m.m_phobos_link_broken() })).toBeNull();
		expect(api.calls('/api/m/phobos')).toEqual([]);
	});
});
