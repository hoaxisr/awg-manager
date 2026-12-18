import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { notifications } from '$lib/stores/notifications';
import type { WarpConfig, WarpProfile, WarpScoutState, WarpSwapEvent } from '$lib/types/warpscout';
import { warpFindJunkPush, warpScanPush } from '$lib/stores/warpscout';
import { defaultFilters } from '$lib/components/warpscout/warpscoutUi';

// Панель Dropdown читает ResizeObserver при открытии; в jsdom его нет.
vi.hoisted(() => {
	Object.defineProperty(globalThis, 'ResizeObserver', {
		writable: true,
		configurable: true,
		value: class {
			observe() {}
			unobserve() {}
			disconnect() {}
		},
	});
});

const api = vi.hoisted(() => ({
	warpscoutState: vi.fn(),
	warpscoutTargets: vi.fn(),
	warpscoutSaveConfig: vi.fn(),
	warpscoutRegister: vi.fn(),
	warpscoutImportAccount: vi.fn(),
	warpscoutLicense: vi.fn(),
	warpscoutDeleteAccount: vi.fn(),
	warpscoutSetAddress: vi.fn(),
	warpscoutFindJunkStart: vi.fn(),
	warpscoutFindJunkStop: vi.fn(),
	warpscoutFindJunkApply: vi.fn(),
	warpscoutClearHistory: vi.fn(),
	warpscoutScanStart: vi.fn(),
	warpscoutScanStop: vi.fn(),
	warpscoutApply: vi.fn(),
	warpscoutExport: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));

// Адрес страницы: Tabs читает ?tab= и пишет его через goto.
const nav = await vi.hoisted(async () => {
	const { writable } = await import('svelte/store');
	const page = writable({ url: new URL('http://router/free-vpn') });
	const goto = vi.fn(async (href: string) => {
		page.set({ url: new URL(href, 'http://router') });
	});
	return { page, goto };
});
vi.mock('$app/stores', () => ({ page: nav.page }));
vi.mock('$app/navigation', () => ({ goto: nav.goto }));

import Page from './+page.svelte';

function profile(id: string): WarpProfile {
	return {
		id,
		name: id,
		enabled: false,
		targetMode: 'kernel',
		targetId: `t-${id}`,
		filters: defaultFilters(0),
		checkIntervalSec: 60,
		failThreshold: 2,
		cooldownSec: 120,
	};
}

function state(config: Partial<WarpConfig> = {}, over: Partial<WarpScoutState> = {}): WarpScoutState {
	return {
		engine: { path: '/opt/sbin/awgm-warpscout', available: true },
		account: null,
		accountUnreadable: false,
		defaultWan: 'ppp0',
		routes: [{ name: 'nwg1', label: 'Office', kind: 'tunnel', up: true }],
		config: {
			profileMode: 'single',
			profiles: [profile('a')],
			awg: { signatureProfile: 'quic_initial', jc: 4, jmin: 40, jmax: 70 },
			...config,
		},
		scan: { running: false, total: 0, done: 0, hits: [] },
		watch: [],
		stats: [],
		history: [],
		...over,
	};
}

async function mount(initial: WarpScoutState) {
	api.warpscoutState.mockResolvedValue(initial);
	api.warpscoutTargets.mockResolvedValue([]);
	const view = render(Page);
	await waitFor(() => expect(searchShown()).toBe(true));
	return view;
}

/** Открыта вкладка «Поиск WARP»: виден раздел «Поиск узлов». */
function searchShown(): boolean {
	return screen.queryByRole('heading', { name: 'Поиск узлов' }) !== null;
}

/** Перейти на вкладку страницы по подписи. */
async function openTab(label: string) {
	await fireEvent.click(screen.getByRole('button', { name: label }));
	await tick();
}

function acctState(): WarpScoutState {
	return state(
		{},
		{
			account: {
				id: 'dev-1',
				warpPlus: false,
				accountType: 'free',
				addressV4: '172.16.0.2',
				addressV6: '',
				publicKey: 'pub-1',
				peerPublicKey: 'peer-1',
				createdAt: '2026-11-12T10:00:00Z',
			},
			usedIpv4: ['172.16.0.2'],
		},
	);
}

describe('/free-vpn', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		notifications.clearAll();
		warpScanPush.set(null);
		warpFindJunkPush.set(null);
		nav.page.set({ url: new URL('http://router/free-vpn') });
	});
	afterEach(cleanup);

	it('saves the scan route without the unsaved profile edits', async () => {
		const initial = state();
		const { container } = await mount(initial);

		// Несохранённая правка профиля: переключение режима.
		await openTab('Автопилот');
		const multi = [...container.querySelectorAll<HTMLButtonElement>('.auto-card button')].find(
			(b) => b.getAttribute('aria-pressed') === 'false' || b.getAttribute('aria-checked') === 'false',
		);
		expect(multi).toBeDefined();
		await fireEvent.click(multi!);
		await waitFor(() => expect(container.querySelector('.save-bar')).not.toBeNull());

		api.warpscoutSaveConfig.mockImplementation(async (cfg: WarpConfig) => cfg);
		await openTab('Поиск WARP');
		await fireEvent.click(screen.getByLabelText<HTMLButtonElement>('Маршрут поиска'));
		await fireEvent.click(screen.getByRole('option', { name: /Office/ }));

		await waitFor(() => expect(api.warpscoutSaveConfig).toHaveBeenCalledTimes(1));
		const sent = api.warpscoutSaveConfig.mock.calls[0][0] as WarpConfig;
		expect(sent.scanInterface).toBe('nwg1');
		expect(sent.profileMode).toBe('single');
		// Правка профилей осталась в черновике и по-прежнему не сохранена.
		await tick();
		await openTab('Автопилот');
		expect(container.querySelector('.save-bar')).not.toBeNull();
	});

	it('applies a scan event without another state request', async () => {
		const { container } = await mount(state());
		const calls = api.warpscoutState.mock.calls.length;

		warpScanPush.set({ running: true, owner: 'manual', total: 200, done: 50, hits: [] });
		await tick();

		const bar = container.querySelector('[role="progressbar"]');
		expect(bar?.getAttribute('aria-valuenow')).toBe('25');
		expect(bar?.getAttribute('aria-label')).toBeTruthy();
		expect(api.warpscoutState.mock.calls.length).toBe(calls);
	});

	it('ignores a scan event that was published before the tab opened', async () => {
		warpScanPush.set({ running: true, owner: 'manual', total: 10, done: 5, hits: [] });
		const { container } = await mount(state());
		await tick();
		expect(container.querySelector('[role="progressbar"]')).toBeNull();
	});

	it('shows the account, obfuscation and search sections in this order on the search tab', async () => {
		await mount(acctState());
		const headings = screen.getAllByRole('heading', { level: 2 }).map((h) => h.textContent?.trim());
		expect(headings).toEqual(['Аккаунт WARP', 'Обфускация AmneziaWG', 'Поиск узлов']);
		expect(screen.getByText('172.16.0.2')).toBeTruthy();
	});

	it('applying a find-junk attempt keeps the unsaved autopilot profile edits', async () => {
		const { container } = await mount(state());
		await openTab('Автопилот');
		const multi = [...container.querySelectorAll<HTMLButtonElement>('.auto-card button')].find(
			(b) => b.getAttribute('aria-pressed') === 'false' || b.getAttribute('aria-checked') === 'false',
		);
		expect(multi).toBeDefined();
		await fireEvent.click(multi!);
		await waitFor(() => expect(container.querySelector('.save-bar')).not.toBeNull());

		const picked = { signatureProfile: 'stun', jc: 6, jmin: 30, jmax: 90, i1: '<b 0xabcd>' };
		const attempt = {
			attempt: 1,
			awg: picked,
			profile: 'stun',
			working: 14,
			scanned: 15,
			total: 15,
			pct: 93,
			durationMs: 2200,
		};
		api.warpscoutState.mockResolvedValue(
			state(
				{ awg: picked },
				{ findJunk: { runId: 2, running: false, attempt: 1, maxAttempts: 8, thresholdPct: 95, attempts: [attempt], best: attempt, applied: true, appliedAttempt: 1 } },
			),
		);
		warpFindJunkPush.set({
			runId: 2,
			running: false,
			attempt: 1,
			maxAttempts: 8,
			thresholdPct: 95,
			attempts: [attempt],
			best: attempt,
			applied: true,
			appliedAttempt: 1,
		});
		await openTab('Поиск WARP');
		await waitFor(() => expect(container.textContent).toContain('Jc 6 · 30–90'));

		await openTab('Автопилот');
		expect(container.querySelector('.save-bar')).not.toBeNull();
		expect(api.warpscoutSaveConfig).not.toHaveBeenCalled();
	});

	it('asks for confirmation before clearing auto-swap history and reloads state', async () => {
		const item: WarpSwapEvent = {
			at: '2026-11-14T10:00:00Z',
			profileId: 'a',
			profileName: 'WARP HEL',
			targetMode: 'kernel',
			targetId: 't-a',
			reason: 'trace timeout',
			oldEndpoint: '162.159.192.1:500',
			newEndpoint: '162.159.192.2:2408',
			colo: 'HEL',
			loc: 'FI',
			pingMs: 24,
			ok: true,
		};
		const { container } = await mount(state({}, { history: [item] }));
		await openTab('Автопилот');
		expect(container.querySelectorAll('.swap-item')).toHaveLength(1);

		const clearBtn = container.querySelector<HTMLButtonElement>('.timeline-head button');
		expect(clearBtn).not.toBeNull();
		await fireEvent.click(clearBtn!);
		expect(api.warpscoutClearHistory).not.toHaveBeenCalled();

		api.warpscoutClearHistory.mockResolvedValue({ ok: true });
		api.warpscoutState.mockResolvedValue(state({}, { history: [] }));

		const confirmBtn = await screen.findByRole('button', { name: /^(Очистить журнал|Clear history)$/i });
		await fireEvent.click(confirmBtn);

		await waitFor(() => expect(api.warpscoutClearHistory).toHaveBeenCalledTimes(1));
		await waitFor(() => expect(container.querySelectorAll('.swap-item')).toHaveLength(0));
	});

	it('opens the tab from ?tab= and writes the clicked tab back to the address', async () => {
		nav.page.set({ url: new URL('http://router/free-vpn?tab=autopilot') });
		api.warpscoutState.mockResolvedValue(acctState());
		api.warpscoutTargets.mockResolvedValue([]);
		const { container } = render(Page);
		await waitFor(() => expect(container.querySelector('.auto-card')).not.toBeNull());
		expect(container.querySelector('.tab.active')?.textContent?.trim()).toBe('Автопилот');
		expect(searchShown()).toBe(false);

		await openTab('ProtonVPN');
		await waitFor(() => expect(nav.goto).toHaveBeenLastCalledWith('/free-vpn?tab=proton', expect.anything()));
		const proton = () => [...container.querySelectorAll('h3')].some((h) => h.textContent?.trim() === 'ProtonVPN');
		expect(proton()).toBe(true);
		expect(container.querySelector('.auto-card')).toBeNull();

		// Вкладка по умолчанию убирает параметр из адреса.
		await openTab('Поиск WARP');
		await waitFor(() => expect(nav.goto).toHaveBeenLastCalledWith('/free-vpn', expect.anything()));
		expect(searchShown()).toBe(true);
		expect(proton()).toBe(false);
	});

	it('shows the engine, connection and account banners above the tabs', async () => {
		const initial = state({}, { engine: { path: '/opt/sbin/x', available: false }, accountUnreadable: true });
		const { container } = await mount(initial);
		const banners = () => [...container.querySelectorAll('.banner')].map((b) => b.textContent ?? '');
		expect(banners()).toHaveLength(2);
		expect(banners()[0]).toContain('/opt/sbin/x');

		// Опрос не удался после загрузки — снимок остаётся, сверху «связь потеряна».
		api.warpscoutState.mockRejectedValueOnce(new Error('offline'));
		document.dispatchEvent(new Event('visibilitychange'));
		await waitFor(() => expect(banners()).toHaveLength(3));
		expect(banners().some((t) => t.includes('offline'))).toBe(true);
		expect(searchShown()).toBe(true);
		const tabs = container.querySelector('.overflow-tabs')!;
		for (const b of container.querySelectorAll('.banner')) {
			expect(b.compareDocumentPosition(tabs) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
		}
	});

	it('shows a failed first load with Retry that loads again', async () => {
		api.warpscoutState.mockRejectedValueOnce(new Error('boom'));
		api.warpscoutTargets.mockResolvedValue([]);
		const { container } = render(Page);
		const retry = await screen.findByRole('button', { name: 'Повторить' });
		expect(container.textContent).toContain('boom');

		api.warpscoutState.mockResolvedValue(state());
		await fireEvent.click(retry);
		await waitFor(() => expect(searchShown()).toBe(true));
		expect(api.warpscoutState).toHaveBeenCalledTimes(2);
	});

	it('disables autoRename via toggle and persists it through SaveConfig', async () => {
		const initial = state();
		api.warpscoutSaveConfig.mockResolvedValue({
			...initial.config,
			autoRename: false,
		});
		const { container } = await mount(initial);
		await openTab('Автопилот');
		const checkbox = container.querySelector<HTMLInputElement>('.auto-pref-check input[type="checkbox"]');
		expect(checkbox).not.toBeNull();
		expect(checkbox!.checked).toBe(true);

		await fireEvent.click(checkbox!);
		await tick();
		expect(checkbox!.checked).toBe(false);

		const saveBtn = await screen.findByRole('button', { name: 'Сохранить' });
		await fireEvent.click(saveBtn);

		await waitFor(() => expect(api.warpscoutSaveConfig).toHaveBeenCalledTimes(1));
		expect(api.warpscoutSaveConfig.mock.calls[0][0].autoRename).toBe(false);
	});


	it('keeps the search settings when leaving for Автопилот and back', async () => {
		await mount(acctState());
		await fireEvent.click(screen.getByLabelText<HTMLInputElement>('WireGuard'));
		await fireEvent.input(screen.getByLabelText<HTMLInputElement>('Сколько найти'), { target: { value: '7' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Показать настройки поиска' }));
		await fireEvent.click(screen.getByLabelText<HTMLInputElement>('Проверять доступ к Telegram внутри туннеля'));

		await openTab('Автопилот');
		expect(searchShown()).toBe(false);
		await openTab('Поиск WARP');

		expect(screen.getByLabelText<HTMLInputElement>('WireGuard').checked).toBe(true);
		expect(screen.getByLabelText<HTMLInputElement>('Сколько найти').value).toBe('7');
		await fireEvent.click(screen.getByRole('button', { name: 'Показать настройки поиска' }));
		expect(screen.getByLabelText<HTMLInputElement>('Проверять доступ к Telegram внутри туннеля').checked).toBe(true);
	});
});
