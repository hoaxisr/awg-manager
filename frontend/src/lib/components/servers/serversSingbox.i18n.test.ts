import { describe, it, expect, afterEach, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import WireguardPage from '../../../routes/servers/wireguard/+page.svelte';
import { routerDnsHint } from './routerDnsHint';
import { locale, m } from '$lib/i18n';

// Всё, чего нет в списке, отвечает отказом: страница ловит ошибки загрузки сама.
const api = vi.hoisted(() => {
	const fns: Record<string, ReturnType<typeof vi.fn>> = {
		managedServerDrift: vi.fn(),
		managedServerRestoreDrift: vi.fn(),
	};
	return new Proxy(fns, {
		get: (t, k: string) => (t[k] ??= vi.fn().mockRejectedValue(new Error('not mocked'))),
	});
});
vi.mock('$lib/api/client', () => ({ api }));
// На настоящей странице url есть до первой отрисовки: корень SvelteKit кладёт его в стор раньше детей.
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://router/servers/wireguard') }) };
});

vi.stubGlobal(
	'fetch',
	vi.fn().mockResolvedValue({ ok: true, json: async () => ({ data: { servers: [], managed: [], managedStats: {} } }) }),
);
vi.stubGlobal(
	'ResizeObserver',
	class {
		observe() {}
		unobserve() {}
		disconnect() {}
	},
);

afterEach(() => {
	locale.set('ru');
	localStorage.clear();
});

describe('servers i18n', () => {
	it('/servers/wireguard, баннер дрейфа: множественные формы счётчика серверов', async () => {
		const drift = [1, 2, 5].map((n) => ({ interfaceName: `Wireguard${n}` }));
		vi.mocked(api.managedServerDrift).mockResolvedValue({ drift: drift.slice(0, 1) });
		const first = render(WireguardPage);
		await waitFor(() => expect(first.container.querySelector('strong')).toBeTruthy());
		expect(first.container.querySelector('strong')?.textContent).toBe(
			'Обнаружен 1 сервер в конфигурации, отсутствующий в NDMS.',
		);
		first.unmount();

		vi.mocked(api.managedServerDrift).mockResolvedValue({ drift });
		const second = render(WireguardPage);
		await waitFor(() => expect(second.container.querySelector('strong')).toBeTruthy());
		expect(second.container.querySelector('strong')?.textContent).toBe(
			'Обнаружено 3 сервера в конфигурации, отсутствующих в NDMS.',
		);

		locale.set('en');
		flushSync();
		expect(second.container.querySelector('strong')?.textContent).toBe(
			'Detected 3 servers in the configuration that are missing in NDMS.',
		);
		expect(screen.getByText('Restore')).toBeTruthy();
	});

	it('routerDnsHint: функция возвращает текст в текущей локали', () => {
		expect(routerDnsHint()).toMatch(/^Запросы к DNS роутера отвечает/);
		locale.set('en');
		expect(routerDnsHint()).toMatch(/^The router’s own resolver answers/);
	});

	it('servers_import_summary: два плюральных селектора', () => {
		expect(m.servers_import_summary({ servers: 1, peers: 2 })).toBe('Файл содержит 1 сервер, 2 пира.');
		expect(m.servers_import_summary({ servers: 5, peers: 21 })).toBe('Файл содержит 5 серверов, 21 пир.');
		locale.set('en');
		expect(m.servers_import_summary({ servers: 1, peers: 2 })).toBe('The file contains 1 server, 2 peers.');
	});
});
