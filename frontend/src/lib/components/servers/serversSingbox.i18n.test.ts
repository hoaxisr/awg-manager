import { describe, it, expect, afterEach, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import WireguardPage from '../../../routes/servers/wireguard/+page.svelte';
import ManagedServerDriftBanner from './ManagedServerDriftBanner.svelte';
import ManagedServerImportModal from './ManagedServerImportModal.svelte';
import { routerDnsHint } from './routerDnsHint';
import { locale, m } from '$lib/i18n';

// Всё, чего нет в списке, отвечает отказом: страница ловит ошибки загрузки сама.
const api = vi.hoisted(() => {
	const fns: Record<string, ReturnType<typeof vi.fn>> = {
		managedServerDrift: vi.fn(),
		managedServerRestoreDrift: vi.fn(),
		managedServerImport: vi.fn(),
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
			'На роутере нет 1 сервера, который есть в настройках панели.',
		);
		first.unmount();

		vi.mocked(api.managedServerDrift).mockResolvedValue({ drift });
		const second = render(WireguardPage);
		await waitFor(() => expect(second.container.querySelector('strong')).toBeTruthy());
		expect(second.container.querySelector('strong')?.textContent).toBe(
			'На роутере нет 3 серверов, которые есть в настройках панели.',
		);

		locale.set('en');
		flushSync();
		expect(second.container.querySelector('strong')?.textContent).toBe(
			'The router is missing 3 servers that are in the panel settings.',
		);
		expect(screen.getByText('Restore')).toBeTruthy();
	});

	it('ManagedServerDriftBanner: у невосстановленного сервера видна причина', async () => {
		vi.mocked(api.managedServerDrift).mockResolvedValue({ drift: [{ interfaceName: 'Wireguard1' }] });
		vi.mocked(api.managedServerRestoreDrift).mockResolvedValue({
			outcomes: [
				{ name: 'Wireguard1', action: 'conflict', conflicts: ['порт 51820 занят', 'подсеть занята'] },
				{ name: 'Wireguard2', action: 'failed', error: 'роутер не ответил' },
				{ name: 'Wireguard3', newName: 'Wireguard9', action: 'renamed', warning: 'обфускации нет' },
			],
		});
		const { container } = render(ManagedServerDriftBanner);
		await waitFor(() => expect(container.querySelector('button')).toBeTruthy());
		container.querySelector('button')?.click();
		await waitFor(() => expect(container.querySelector('.drift-result')).toBeTruthy());
		expect([...container.querySelectorAll('.drift-warning')].map((el) => el.textContent)).toEqual([
			'Wireguard1: порт 51820 занят',
			'Wireguard1: подсеть занята',
			'Wireguard2: роутер не ответил',
			'Wireguard9: обфускации нет',
		]);
	});

	it.each([
		[
			'всё восстановлено',
			[
				{ name: 'Wireguard1', action: 'created' },
				{ name: 'Wireguard2', newName: 'Wireguard9', action: 'renamed' },
				{ name: 'Wireguard3', action: 'merged', addedPeers: 2 },
				{ name: 'Wireguard4', action: 'merged' },
			],
			'Готово:',
			['Wireguard1 — восстановлен', 'Wireguard2 — восстановлен как Wireguard9', 'Wireguard3 — добавлены недостающие клиенты: 2', 'Wireguard4 — уже на роутере, все клиенты на месте'],
		],
		[
			'частично; незнакомый код — нейтрально',
			[
				{ name: 'Wireguard1', action: 'created' },
				{ name: 'Wireguard2', action: 'conflict' },
				{ name: 'Wireguard3', action: 'teleported' },
			],
			'Восстановлено 1 из 3:',
			['Wireguard1 — восстановлен', 'Wireguard2 — не восстановлен', 'Wireguard3 — результат неизвестен'],
		],
		[
			'полный отказ',
			[
				{ name: 'Wireguard1', action: 'conflict' },
				{ name: 'Wireguard2', action: 'failed' },
			],
			'Серверы не восстановлены:',
			['Wireguard1 — не восстановлен', 'Wireguard2 — не восстановлен'],
		],
	])('ManagedServerDriftBanner: %s', async (_, outcomes, title, pills) => {
		vi.mocked(api.managedServerDrift).mockResolvedValue({ drift: [{ interfaceName: 'Wireguard1' }] });
		vi.mocked(api.managedServerRestoreDrift).mockResolvedValue({ outcomes });
		const { container } = render(ManagedServerDriftBanner);
		await waitFor(() => expect(container.querySelector('button')).toBeTruthy());
		container.querySelector('button')?.click();
		await waitFor(() => expect(container.querySelector('.drift-result')).toBeTruthy());
		expect(container.querySelector('.drift-result')?.firstChild?.textContent?.trim()).toBe(title);
		expect([...container.querySelectorAll('.drift-pill')].map((el) => el.textContent)).toEqual(pills);
	});

	it('ManagedServerImportModal: итог словами, причины видны', async () => {
		vi.mocked(api.managedServerImport).mockResolvedValue({
			outcomes: [
				{ name: 'Wireguard0', action: 'created' },
				{ name: 'Wireguard1', newName: 'Wireguard9', action: 'renamed' },
				{ name: 'Wireguard2', action: 'merged', addedPeers: 2 },
				{ name: 'Wireguard3', action: 'conflict', conflicts: ['номер интерфейса занят другим сервером'] },
				{ name: 'Wireguard4', action: 'failed', error: 'роутер не ответил' },
			],
		});
		const file = { version: 1, type: 'x', exportedAt: '', managedServers: [] };
		const { baseElement } = render(ManagedServerImportModal, { open: true, file, onclose: () => {} });
		screen.getByRole('button', { name: m.tunnel_edit_import_button() }).click();
		await waitFor(() => expect(baseElement.querySelector('.results')).toBeTruthy());
		expect([...baseElement.querySelectorAll('.row')].map((el) => el.textContent?.replace(/\s+/g, ' ').trim())).toEqual([
			'Wireguard0 — создан',
			'Wireguard1 — восстановлен как Wireguard9',
			'Wireguard2 — добавлены недостающие клиенты: 2',
			'Wireguard3 — не восстановлен номер интерфейса занят другим сервером',
			'Wireguard4 — не восстановлен роутер не ответил',
		]);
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
