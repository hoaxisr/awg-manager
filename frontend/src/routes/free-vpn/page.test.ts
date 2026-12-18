import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { get } from 'svelte/store';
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
	await waitFor(() => expect(view.container.querySelector('.top-bar')).not.toBeNull());
	return view;
}

/** Перейти на вкладку страницы по подписи. */
async function openTab(label: string) {
	await fireEvent.click(screen.getByRole('button', { name: label }));
	await tick();
}

function chip(container: HTMLElement, index: number): HTMLButtonElement {
	return container.querySelectorAll<HTMLButtonElement>('.status-chip')[index];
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
		await fireEvent.click(chip(container, 0));
		const option = [...container.querySelectorAll<HTMLButtonElement>('.route-opt')].at(-1)!;
		await fireEvent.click(option);

		await waitFor(() => expect(api.warpscoutSaveConfig).toHaveBeenCalledTimes(1));
		const sent = api.warpscoutSaveConfig.mock.calls[0][0] as WarpConfig;
		expect(sent.scanInterface).toBe('nwg1');
		expect(sent.profileMode).toBe('single');
		// Правка профилей осталась в черновике и по-прежнему не сохранена.
		await tick();
		await openTab('Автопилот');
		expect(container.querySelector('.save-bar')).not.toBeNull();
	});

	it('closes a popover on Escape and returns focus to its chip', async () => {
		const { container } = await mount(state());
		const routeChip = chip(container, 0);
		await fireEvent.click(routeChip);
		expect(container.querySelector('[role="dialog"]')).not.toBeNull();

		await fireEvent.keyDown(window, { key: 'Escape' });
		expect(container.querySelector('[role="dialog"]')).toBeNull();
		expect(document.activeElement).toBe(routeChip);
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

	it('puts the WARP account section at the top of the search tab, not in a chip', async () => {
		const { container } = await mount(acctState());
		expect(screen.getByRole('heading', { name: 'Аккаунт WARP' })).toBeTruthy();
		expect(screen.getByText('172.16.0.2')).toBeTruthy();
		const chips = Array.from(container.querySelectorAll('.status-chip')).map((c) => c.textContent ?? '');
		expect(chips.some((t) => t.includes('172.16.0.2'))).toBe(false);
		expect(screen.getByRole('heading', { name: 'Обфускация AmneziaWG' })).toBeTruthy();
	});

	it('clamps scan limit input to 1..100 on typing and restores default on blur when empty', async () => {
		const { container } = await mount(acctState());
		const input = container.querySelector<HTMLInputElement>('.limit-input')!;
		expect(input).not.toBeNull();
		expect(input.value).toBe('20');

		await fireEvent.input(input, { target: { value: '200' } });
		expect(input.value).toBe('100');

		await fireEvent.input(input, { target: { value: '1005' } });
		expect(input.value).toBe('100');

		await fireEvent.input(input, { target: { value: '' } });
		expect(input.value).toBe('');

		await fireEvent.blur(input);
		expect(input.value).toBe('20');
	});

	it('shows WARP routes in route picker', async () => {
		const initial = state(
			{},
			{
				routes: [
					{ name: 'nwg1', label: 'Office', kind: 'tunnel', up: true },
					{
						name: 'nwg3',
						label: 'WARP HEL',
						kind: 'warp',
						up: true,
						tunnelMode: 'native',
						tunnelId: 'awg50',
					},
				],
			},
		);
		const { container } = await mount(initial);

		// Route picker lists the WARP-in-WARP group option
		await fireEvent.click(chip(container, 0));
		expect(container.textContent).toContain('WARP HEL');
		await fireEvent.keyDown(window, { key: 'Escape' });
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

	it('shows scanner obfuscation summary in swap modal and blocks native swap when protocol is wg', async () => {
		const initial = acctState();
		initial.config.awg = { signatureProfile: 'dtls', jc: 5, jmin: 24, jmax: 105 };
		initial.scan = {
			running: false,
			owner: 'manual',
			total: 1,
			done: 1,
			hits: [
				{
					endpoint: '162.159.192.1:2408',
					handshakeMs: 25,
					pingMs: 25,
					colo: 'HEL',
					loc: 'FI',
					warp: 'on',
					tgOk: true,
				},
			],
		};
		api.warpscoutState.mockResolvedValue(initial);
		api.warpscoutTargets.mockResolvedValue([
			{
				mode: 'native',
				id: 'nat1',
				name: 'WARP Native',
				iface: 'awg0',
				endpoint: '162.159.192.2:2408',
				addressV4: '172.16.0.2',
				isWarp: true,
				running: true,
				protected: false,
			},
		]);

		const view = render(Page);
		await waitFor(() => expect(view.container.querySelector('.actions-cell')).not.toBeNull());

		// Open swap modal in AWG mode: summary shows active Jc/Jmin/Jmax and Swap is enabled.
		const swapRowBtn = view.container.querySelector<HTMLButtonElement>(
			'.actions-cell button:last-of-type',
		);
		expect(swapRowBtn).not.toBeNull();
		await fireEvent.click(swapRowBtn!);

		const dialog = await waitFor(() => {
			const el = document.body.querySelector('[role="dialog"]');
			expect(el).not.toBeNull();
			return el!;
		});
		expect(dialog.textContent).toContain('5');
		expect(dialog.textContent).toContain('24');
		expect(dialog.textContent).toContain('105');

		const modalBtns = [...dialog.querySelectorAll<HTMLButtonElement>('footer button, .modal-footer button')];
		const swapConfirmAwg = modalBtns.at(-1);
		expect(swapConfirmAwg).toBeDefined();
		expect(swapConfirmAwg!.disabled).toBe(false);

		// Close modal, switch scanner protocol to WireGuard, and re-open swap modal.
		const cancelBtn = modalBtns[0];
		expect(cancelBtn).toBeDefined();
		await fireEvent.click(cancelBtn);
		await waitFor(() => expect(document.body.querySelector('[role="dialog"]')).toBeNull());

		const wgBtn = [...view.container.querySelectorAll<HTMLButtonElement>('.proto-seg button')].find(
			(b) => b.textContent?.trim() === 'WireGuard',
		);
		expect(wgBtn).toBeDefined();
		await fireEvent.click(wgBtn!);

		await fireEvent.click(swapRowBtn!);
		const wgDialog = await waitFor(() => {
			const el = document.body.querySelector('[role="dialog"]');
			expect(el).not.toBeNull();
			return el!;
		});
		const wgSwapConfirm = [
			...wgDialog.querySelectorAll<HTMLButtonElement>('footer button, .modal-footer button'),
		].at(-1);
		expect(wgSwapConfirm).toBeDefined();
		expect(wgSwapConfirm!.disabled).toBe(true);
		expect(wgDialog.textContent).toContain('WireGuard');
	});

	it('opens the tab from ?tab= and writes the clicked tab back to the address', async () => {
		nav.page.set({ url: new URL('http://router/free-vpn?tab=autopilot') });
		api.warpscoutState.mockResolvedValue(acctState());
		api.warpscoutTargets.mockResolvedValue([]);
		const { container } = render(Page);
		await waitFor(() => expect(container.querySelector('.auto-card')).not.toBeNull());
		expect(container.querySelector('.tab.active')?.textContent?.trim()).toBe('Автопилот');
		expect(container.querySelector('.top-bar')).toBeNull();

		await openTab('ProtonVPN');
		await waitFor(() => expect(nav.goto).toHaveBeenLastCalledWith('/free-vpn?tab=proton', expect.anything()));
		const proton = () => [...container.querySelectorAll('h3')].some((h) => h.textContent?.trim() === 'ProtonVPN');
		expect(proton()).toBe(true);
		expect(container.querySelector('.auto-card')).toBeNull();

		// Вкладка по умолчанию убирает параметр из адреса.
		await openTab('Поиск WARP');
		await waitFor(() => expect(nav.goto).toHaveBeenLastCalledWith('/free-vpn', expect.anything()));
		expect(container.querySelector('.top-bar')).not.toBeNull();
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
		expect(container.querySelector('.top-bar')).not.toBeNull();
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
		await waitFor(() => expect(container.querySelector('.top-bar')).not.toBeNull());
		expect(api.warpscoutState).toHaveBeenCalledTimes(2);
	});

	it('exports .conf file from hit row action button', async () => {
		const initial = acctState();
		initial.scan = {
			running: false,
			owner: 'manual',
			total: 1,
			done: 1,
			hits: [
				{
					endpoint: '162.159.192.10:2408',
					handshakeMs: 22,
					pingMs: 24,
					colo: 'HEL',
					loc: 'FI',
					warp: 'on',
					tgOk: true,
				},
			],
		};
		api.warpscoutExport.mockResolvedValueOnce({
			filename: 'warp-hel-awg.conf',
			content: '[Interface]\nPrivateKey = x\n',
		});
		const origCreateUrl = URL.createObjectURL;
		const origRevokeUrl = URL.revokeObjectURL;
		const createUrlSpy = vi.fn(() => 'blob:mock');
		const revokeUrlSpy = vi.fn();
		URL.createObjectURL = createUrlSpy;
		URL.revokeObjectURL = revokeUrlSpy;
		const clickSpy = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});
		const selectSpy = vi.spyOn(HTMLTextAreaElement.prototype, 'select');

		try {
			const view = await mount(initial);
			await waitFor(() => expect(view.container.querySelector('.actions-desktop')).not.toBeNull());
			const desktopActions = view.container.querySelector<HTMLElement>('.actions-desktop')!;
			const createBtn = desktopActions.querySelector<HTMLButtonElement>('button[title="Создать новый туннель WARP"]');
			const swapBtn = desktopActions.querySelector<HTMLButtonElement>('button[title="Подменить узел в существующем туннеле"]');
			expect(createBtn?.textContent?.trim()).toBe('Создать');
			expect(swapBtn?.textContent?.trim()).toBe('Подменить');

			const moreBtn = desktopActions.querySelector<HTMLButtonElement>('.row-more-btn');
			expect(moreBtn).not.toBeNull();
			expect(moreBtn!.getAttribute('aria-expanded')).toBe('false');
			await fireEvent.click(moreBtn!);
			expect(moreBtn!.getAttribute('aria-expanded')).toBe('true');

			const menu = await waitFor(() => {
				const el = view.container.querySelector<HTMLElement>('.row-overflow-menu');
				expect(el).not.toBeNull();
				return el!;
			});
			const menuButtons = Array.from(menu.querySelectorAll<HTMLButtonElement>('button'));
			expect(menuButtons.length).toBe(2);
			await waitFor(() => expect(document.activeElement).toBe(menuButtons[0]));

			await fireEvent.keyDown(menu, { key: 'ArrowDown' });
			expect(document.activeElement).toBe(menuButtons[1]);

			await fireEvent.keyDown(menu, { key: 'Escape' });
			await waitFor(() => expect(view.container.querySelector('.row-overflow-menu')).toBeNull());
			expect(document.activeElement).toBe(moreBtn);
			expect(moreBtn!.getAttribute('aria-expanded')).toBe('false');

			await fireEvent.click(moreBtn!);
			await waitFor(() => expect(document.activeElement?.closest('.row-overflow-menu')).not.toBeNull());
			await fireEvent.keyDown(document.activeElement!, { key: 'Tab' });
			await waitFor(() => expect(view.container.querySelector('.row-overflow-menu')).toBeNull());
			expect(document.activeElement).toBe(moreBtn);

			await fireEvent.click(moreBtn!);
			const reopened = await waitFor(() => {
				const el = view.container.querySelector<HTMLElement>('.row-overflow-menu');
				expect(el).not.toBeNull();
				return el!;
			});
			const exportItem = Array.from(reopened.querySelectorAll<HTMLButtonElement>('button')).find((btn) =>
				btn.textContent?.includes('Скачать .conf'),
			);
			expect(exportItem).not.toBeUndefined();
			await fireEvent.click(exportItem!);

			await waitFor(() =>
				expect(api.warpscoutExport).toHaveBeenCalledWith({
					endpoint: '162.159.192.10:2408',
					colo: 'HEL',
					protocol: 'awg',
				}),
			);
			expect(createUrlSpy).toHaveBeenCalled();
			expect(revokeUrlSpy).toHaveBeenCalledWith('blob:mock');
			await waitFor(() => expect(view.container.querySelector('.row-overflow-menu')).toBeNull());
			expect(document.activeElement).toBe(moreBtn);

			// Копирование по plain HTTP: select() в браузере забирает фокус в скрытый textarea
			// (в jsdom — нет, поэтому подмена), после копирования он возвращается.
			selectSpy.mockImplementation(function (this: HTMLTextAreaElement) {
				this.focus();
			});
			await fireEvent.click(moreBtn!);
			await waitFor(() => expect(document.activeElement?.closest('.row-overflow-menu')).not.toBeNull());
			await fireEvent.click(screen.getByRole('button', { name: 'Копировать IP:порт' }));
			await waitFor(() => expect(view.container.querySelector('.row-overflow-menu')).toBeNull());
			expect(document.activeElement).toBe(moreBtn);

			// Повторно открываем меню и проверяем закрытие при скролле таблицы .hits-table-wrap.
			await fireEvent.click(moreBtn!);
			await waitFor(() => expect(view.container.querySelector('.row-overflow-menu')).not.toBeNull());
			const wrap = view.container.querySelector<HTMLElement>('.hits-table-wrap')!;
			await fireEvent.scroll(wrap);
			await waitFor(() => expect(view.container.querySelector('.row-overflow-menu')).toBeNull());

			// Сдвигаем строку при живом обновлении SSE — плавающее меню закрывается вместо зависания.
			await fireEvent.click(moreBtn!);
			await waitFor(() => expect(document.activeElement?.closest('.row-overflow-menu')).not.toBeNull());
			warpScanPush.set({
				running: true,
				owner: 'manual',
				total: 2,
				done: 2,
				hits: [
					{
						endpoint: '162.159.193.5:2408',
						handshakeMs: 10,
						pingMs: 12,
						colo: 'ARN',
						loc: 'SE',
						warp: 'on',
						tgOk: true,
					},
					initial.scan.hits![0],
				],
			});
			await waitFor(() => expect(view.container.querySelector('.row-overflow-menu')).toBeNull());
			// Строка жива — фокус возвращается на её «⋯».
			expect(moreBtn!.isConnected).toBe(true);
			expect(document.activeElement).toBe(moreBtn);
		} finally {
			clickSpy.mockRestore();
			selectSpy.mockRestore();
			URL.createObjectURL = origCreateUrl;
			URL.revokeObjectURL = origRevokeUrl;
		}
	});

	it('renders WarpChipPopover inside SideDrawer on mobile viewports', async () => {
		const origMatchMedia = window.matchMedia;
		Object.defineProperty(window, 'matchMedia', {
			configurable: true,
			writable: true,
			value: (query: string) => ({
				matches: query === '(max-width: 768px)',
				media: query,
				onchange: null,
				addListener: vi.fn(),
				removeListener: vi.fn(),
				addEventListener: vi.fn(),
				removeEventListener: vi.fn(),
				dispatchEvent: vi.fn(),
			}),
		});
		try {
			const { container } = await mount(acctState());
			const filterToggle = container.querySelector<HTMLButtonElement>('button.mobile-filters-toggle');
			expect(filterToggle).not.toBeNull();
			expect(filterToggle?.hasAttribute('aria-label')).toBe(false);
			expect(filterToggle!.getAttribute('aria-expanded')).toBe('false');
			await fireEvent.click(filterToggle!);
			expect(filterToggle!.getAttribute('aria-expanded')).toBe('true');
			expect(container.querySelector('.filter-strip-body.mobile-open')).not.toBeNull();

			await fireEvent.click(chip(container, 0));

			const drawer = await waitFor(() => {
				const el = container.querySelector<HTMLElement>('.drawer[role="dialog"][aria-modal="true"]');
				expect(el).not.toBeNull();
				return el!;
			});
			expect(drawer.querySelector('.drawer-handle')).not.toBeNull();
			expect(container.querySelector('.popover')).toBeNull();

			const backdrop = container.querySelector<HTMLElement>('.backdrop');
			expect(backdrop).not.toBeNull();
			await fireEvent.click(backdrop!);
			await waitFor(() => expect(container.querySelector('.drawer')).toBeNull());
		} finally {
			Object.defineProperty(window, 'matchMedia', {
				configurable: true,
				writable: true,
				value: origMatchMedia,
			});
		}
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

	it('shows WARP+ warning notification when tunnel creation returns licenseWarning', async () => {
		const initial: WarpScoutState = {
			...acctState(),
			scan: {
				running: false,
				total: 1,
				done: 1,
				hits: [{ endpoint: '162.159.193.9:2408', handshakeMs: 20, pingMs: 42, colo: 'HEL', loc: 'FI', warp: 'on', tgOk: true }],
			},
		};
		api.warpscoutApply.mockResolvedValue({
			tunnel: { mode: 'kernel', id: 'awg9', name: 'WARP HEL', iface: 'awg9', endpoint: '162.159.193.9:2408', isWarp: true, running: true, protected: false },
			licenseWarning: 'device_limit',
		});

		await mount(initial);
		const createButtons = await screen.findAllByRole('button', { name: 'Создать' });
		await fireEvent.click(createButtons[0]);
		const modalCreateButtons = await screen.findAllByRole('button', { name: 'Создать' });
		await fireEvent.click(modalCreateButtons.at(-1)!);

		await waitFor(() => expect(api.warpscoutApply).toHaveBeenCalledTimes(1));
		await waitFor(() => {
			const list = get(notifications);
			expect(list.some((n) => n.type === 'success' && n.message.includes('WARP HEL'))).toBe(true);
			expect(list.some((n) => n.type === 'warning' && n.message.includes('достигнут лимит устройств'))).toBe(true);
		});
	});

	it('toggles adaptive obfuscation and sends clamped searchSeconds to scan start, hiding it for WireGuard', async () => {
		api.warpscoutScanStart.mockResolvedValue({ ok: true });
		const { container } = await mount(acctState());

		const adaptiveToggle = screen.getAllByLabelText('Автоподбор обфускации')[0] as HTMLInputElement;
		expect(adaptiveToggle).toBeDefined();
		expect(container.querySelector('#scan-search-sec')).toBeNull();

		await fireEvent.click(adaptiveToggle);
		const budgetInput = await waitFor(() => {
			const el = container.querySelector<HTMLInputElement>('#scan-search-sec');
			expect(el).not.toBeNull();
			return el!;
		});
		expect(budgetInput.value).toBe('30');

		await fireEvent.input(budgetInput, { target: { value: '45' } });
		const scanBtn = screen.getByRole('button', { name: 'Сканировать' });
		await fireEvent.click(scanBtn);

		await waitFor(() => expect(api.warpscoutScanStart).toHaveBeenCalledTimes(1));
		expect(api.warpscoutScanStart).toHaveBeenCalledWith(
			expect.objectContaining({
				filters: expect.objectContaining({
					protocol: 'awg',
					adaptive: true,
					searchSeconds: 45,
				}),
			}),
		);

		const wgBtn = [...container.querySelectorAll<HTMLButtonElement>('.proto-seg button')].find(
			(b) => b.textContent?.trim() === 'WireGuard',
		);
		expect(wgBtn).toBeDefined();
		await fireEvent.click(wgBtn!);
		expect(container.querySelector('#scan-search-sec')).toBeNull();
	});

	it('forwards hit.awg matched by adaptive scan into create, swap, and .conf export', async () => {
		const matchedAwg = {
			signatureProfile: 'quic_initial',
			signatureHostPreset: 'ru_whitelist' as const,
			generatedDomain: 'gosuslugi.ru',
			jc: 6,
			jmin: 22,
			jmax: 88,
			i1: '<b 0xc000000001>',
		};
		const initial: WarpScoutState = {
			...acctState(),
			scan: {
				running: false,
				owner: 'manual',
				total: 4,
				done: 2,
				hits: [
					{
						endpoint: '162.159.193.20:2408',
						handshakeMs: 18,
						pingMs: 26,
						colo: 'HEL',
						loc: 'FI',
						warp: 'on',
						tgOk: true,
						awg: matchedAwg,
					},
				],
			},
		};
		api.warpscoutState.mockResolvedValue(initial);
		api.warpscoutTargets.mockResolvedValue([
			{
				mode: 'kernel',
				id: 'k1',
				name: 'WARP HEL',
				iface: 'awg1',
				endpoint: '162.159.192.1:2408',
				addressV4: '172.16.0.2',
				isWarp: true,
				running: true,
				protected: false,
			},
		]);
		api.warpscoutApply.mockResolvedValue({
			tunnel: {
				mode: 'kernel',
				id: 'k2',
				name: 'WARP HEL',
				iface: 'awg2',
				endpoint: '162.159.193.20:2408',
				isWarp: true,
				running: true,
				protected: false,
			},
		});
		api.warpscoutExport.mockResolvedValue({ filename: 'warp-hel-awg.conf', content: '[Interface]\n' });

		const createUrlSpy = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:mock');
		const revokeUrlSpy = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {});
		const clickSpy = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});
		try {
			const view = render(Page);
			await waitFor(() => expect(view.container.querySelector('.awg-pill')).not.toBeNull());
			expect(view.container.querySelector('.awg-pill')?.textContent?.trim()).toBe('gosuslugi.ru');

			// 1. Create tunnel modal displays matched AWG and sends hit.awg.
			const desktopBtns = view.container.querySelectorAll<HTMLButtonElement>('.actions-desktop button');
			const createBtn = desktopBtns[0];
			expect(createBtn).toBeDefined();
			await fireEvent.click(createBtn);
			const createDialog = await waitFor(() => {
				const el = document.body.querySelector('[role="dialog"]');
				expect(el).not.toBeNull();
				return el!;
			});
			expect(createDialog.textContent).toContain('gosuslugi.ru');
			expect(createDialog.textContent).toContain('Jc 6');
			const createSubmit = [...createDialog.querySelectorAll<HTMLButtonElement>('footer button, .modal-footer button')].at(-1)!;
			await fireEvent.click(createSubmit);
			await waitFor(() => expect(api.warpscoutApply).toHaveBeenCalledTimes(1));
			expect(api.warpscoutApply).toHaveBeenLastCalledWith(
				expect.objectContaining({
					action: 'create',
					endpoint: '162.159.193.20:2408',
					awg: matchedAwg,
				}),
			);

			// 2. Swap modal displays matched AWG and sends hit.awg.
			const swapBtn = desktopBtns[1];
			expect(swapBtn).toBeDefined();
			await fireEvent.click(swapBtn);
			const swapDialog = await waitFor(() => {
				const el = document.body.querySelector('[role="dialog"]');
				expect(el).not.toBeNull();
				return el!;
			});
			expect(swapDialog.textContent).toContain('gosuslugi.ru');
			expect(swapDialog.textContent).toContain('22–88');
			const swapSubmit = [...swapDialog.querySelectorAll<HTMLButtonElement>('footer button, .modal-footer button')].at(-1)!;
			await fireEvent.click(swapSubmit);
			await waitFor(() => expect(api.warpscoutApply).toHaveBeenCalledTimes(2));
			expect(api.warpscoutApply).toHaveBeenLastCalledWith(
				expect.objectContaining({
					action: 'swap',
					endpoint: '162.159.193.20:2408',
					awg: matchedAwg,
				}),
			);

			// 3. Export .conf passes hit.awg.
			const moreBtn = view.container.querySelector<HTMLButtonElement>('.actions-cell .row-more-btn')!;
			await fireEvent.click(moreBtn);
			const menu = await waitFor(() => {
				const el = view.container.querySelector<HTMLElement>('.row-overflow-menu');
				expect(el).not.toBeNull();
				return el!;
			});
			const exportItem = Array.from(menu.querySelectorAll<HTMLButtonElement>('button')).find((b) =>
				b.textContent?.includes('Скачать .conf'),
			)!;
			await fireEvent.click(exportItem);
			await waitFor(() =>
				expect(api.warpscoutExport).toHaveBeenCalledWith({
					endpoint: '162.159.193.20:2408',
					colo: 'HEL',
					protocol: 'awg',
					awg: matchedAwg,
				}),
			);

			// 4. Open overflow menu exports fresh hit.awg if an active adaptive scan improves the same row in place.
			const fasterAwg = {
				...matchedAwg,
				signatureHostPreset: 'cdn' as const,
				generatedDomain: 'cloudflare.com',
				jc: 5,
			};
			await fireEvent.click(moreBtn);
			await waitFor(() => expect(view.container.querySelector('.row-overflow-menu')).not.toBeNull());
			warpScanPush.set({
				running: true,
				owner: 'manual',
				total: 4,
				done: 3,
				hits: [
					{
						endpoint: '162.159.193.20:2408',
						handshakeMs: 14,
						pingMs: 19,
						colo: 'HEL',
						loc: 'FI',
						warp: 'on',
						tgOk: true,
						awg: fasterAwg,
					},
				],
			});
			await tick();
			const updatedMenu = view.container.querySelector<HTMLElement>('.row-overflow-menu')!;
			const updatedExportItem = Array.from(updatedMenu.querySelectorAll<HTMLButtonElement>('button')).find((b) =>
				b.textContent?.includes('Скачать .conf'),
			)!;
			await fireEvent.click(updatedExportItem);
			await waitFor(() =>
				expect(api.warpscoutExport).toHaveBeenLastCalledWith({
					endpoint: '162.159.193.20:2408',
					colo: 'HEL',
					protocol: 'awg',
					awg: fasterAwg,
				}),
			);
		} finally {
			createUrlSpy.mockRestore();
			revokeUrlSpy.mockRestore();
			clickSpy.mockRestore();
		}
	});
});
