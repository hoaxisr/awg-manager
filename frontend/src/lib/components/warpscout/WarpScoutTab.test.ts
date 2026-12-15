import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { get } from 'svelte/store';
import { tick } from 'svelte';
import { notifications } from '$lib/stores/notifications';
import type { WarpConfig, WarpFindJunkStatus, WarpProfile, WarpScoutState, WarpSwapEvent } from '$lib/types/warpscout';
import { warpFindJunkPush, warpScanPush } from '$lib/stores/warpscout';
import { defaultFilters } from './warpscoutUi';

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
	warpscoutSetTunnelVia: vi.fn(),
	warpscoutExport: vi.fn(),
	warpscoutUsqueInstall: vi.fn(),
	warpscoutMasqueStart: vi.fn(),
	warpscoutMasqueStop: vi.fn(),
	warpscoutMasqueDelete: vi.fn(),
	warpscoutMasqueDefaultRoute: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));

import WarpScoutTab from './WarpScoutTab.svelte';
import WarpProfileEditor from './WarpProfileEditor.svelte';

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
	const view = render(WarpScoutTab);
	await waitFor(() => expect(view.container.querySelector('.top-bar')).not.toBeNull());
	return view;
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

describe('WarpScoutTab', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		notifications.clearAll();
		warpScanPush.set(null);
		warpFindJunkPush.set(null);
	});
	afterEach(cleanup);

	it('saves the scan route without the unsaved profile edits', async () => {
		const initial = state();
		const { container } = await mount(initial);

		// Несохранённая правка профиля: переключение режима.
		const multi = [...container.querySelectorAll<HTMLButtonElement>('.auto-card button')].find(
			(b) => b.getAttribute('aria-pressed') === 'false' || b.getAttribute('aria-checked') === 'false',
		);
		expect(multi).toBeDefined();
		await fireEvent.click(multi!);
		await waitFor(() => expect(container.querySelector('.save-bar')).not.toBeNull());

		api.warpscoutSaveConfig.mockImplementation(async (cfg: WarpConfig) => cfg);
		await fireEvent.click(chip(container, 1));
		const option = [...container.querySelectorAll<HTMLButtonElement>('.route-opt')].at(-1)!;
		await fireEvent.click(option);

		await waitFor(() => expect(api.warpscoutSaveConfig).toHaveBeenCalledTimes(1));
		const sent = api.warpscoutSaveConfig.mock.calls[0][0] as WarpConfig;
		expect(sent.scanInterface).toBe('nwg1');
		expect(sent.profileMode).toBe('single');
		// Правка профилей осталась в черновике и по-прежнему не сохранена.
		await tick();
		expect(container.querySelector('.save-bar')).not.toBeNull();
	});

	it('closes a popover on Escape and returns focus to its chip', async () => {
		const { container } = await mount(state());
		const routeChip = chip(container, 1);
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

	it('warns on IPv4 conflict in account popover, suggests free IP and saves it', async () => {
		const initial = acctState();
		api.warpscoutState.mockResolvedValue(initial);
		api.warpscoutTargets.mockResolvedValue([
			{
				mode: 'kernel',
				id: 't1',
				name: 'WARP HEL',
				iface: 'nwg3',
				endpoint: '162.159.192.1:2408',
				addressV4: '172.16.0.2',
				isWarp: true,
				running: true,
				protected: false,
			},
		]);
		api.warpscoutSetAddress.mockImplementation(async (addressV4: string) => ({
			...initial.account!,
			addressV4,
		}));

		const view = render(WarpScoutTab);
		await waitFor(() => expect(view.container.querySelector('.top-bar')).not.toBeNull());
		await fireEvent.click(chip(view.container, 0));

		const suggestBtn = await waitFor(() => {
			const b = Array.from(view.container.querySelectorAll<HTMLButtonElement>('button')).find(
				(x) => x.textContent?.includes('172.16.0.3'),
			);
			expect(b).toBeDefined();
			return b!;
		});
		expect(suggestBtn.textContent).toContain('172.16.0.3');
		await fireEvent.click(suggestBtn);

		const input = view.container.querySelector<HTMLInputElement>('#warp-acct-ipv4')!;
		expect(input.value).toBe('172.16.0.3');

		const form = input.closest('form')!;
		await fireEvent.submit(form);
		await waitFor(() => expect(api.warpscoutSetAddress).toHaveBeenCalledWith('172.16.0.3'));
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

	it('shows WARP routes in route picker and copies obfuscation from existing tunnel', async () => {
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
				obfuscationSources: [
					{
						id: 'awg20',
						name: 'NuxtAWG',
						iface: 'opkgtun20',
						mode: 'kernel',
						running: true,
						isWarp: false,
						awg: {
							signatureProfile: 'custom',
							jc: 6,
							jmin: 15,
							jmax: 65,
							i1: '<b 0xdead><r 4>',
						},
					},
				],
			},
		);
		const { container } = await mount(initial);

		// Route picker lists the WARP-in-WARP group option
		await fireEvent.click(chip(container, 1));
		expect(container.textContent).toContain('WARP HEL');
		await fireEvent.keyDown(window, { key: 'Escape' });

		// AWG popover copies parameters from an existing tunnel
		await fireEvent.click(chip(container, 0));
		const copyOption = () => screen.getByRole('option', { name: /NuxtAWG/ });
		await fireEvent.click(screen.getByLabelText(/Copy from existing tunnel|Скопировать из рабочего туннеля/));
		await fireEvent.click(copyOption());
		await tick();
		expect(chip(container, 0).textContent).toContain('Jc 6');
	});

	it('streams find-junk SSE attempts, guards zero/incomplete results, and applies best without clobbering unsaved profile draft', async () => {
		const initial = state();
		const { container } = await mount(initial);

		// Вносим несохранённую правку профиля автопилота до работы с find-junk.
		const multi = [...container.querySelectorAll<HTMLButtonElement>('.auto-card button')].find(
			(b) => b.getAttribute('aria-pressed') === 'false' || b.getAttribute('aria-checked') === 'false',
		);
		expect(multi).toBeDefined();
		await fireEvent.click(multi!);
		await waitFor(() => expect(container.querySelector('.save-bar')).not.toBeNull());

		// Открываем поповер обфускации AWG (chip 0 при account=null).
		await fireEvent.click(chip(container, 0));
		const dialog = () => container.querySelector('[role="dialog"]')!;
		expect(dialog()).not.toBeNull();

		// 1) При нулевых/неполных результатах кнопка «Применить лучший» не появляется.
		const zeroOrIncomplete: WarpFindJunkStatus = {
			runId: 1,
			running: false,
			attempt: 2,
			maxAttempts: 8,
			thresholdPct: 95,
			attempts: [
				{
					attempt: 1,
					awg: { signatureProfile: 'dns', jc: 4, jmin: 20, jmax: 50 },
					profile: 'dns',
					working: 0,
					scanned: 15,
					total: 15,
					pct: 0,
					durationMs: 2100,
				},
				{
					attempt: 2,
					awg: { signatureProfile: 'stun', jc: 5, jmin: 25, jmax: 75 },
					profile: 'stun',
					working: 10,
					scanned: 10,
					total: 15,
					pct: 67,
					durationMs: 1800,
					incomplete: true,
				},
			],
		};
		warpFindJunkPush.set(zeroOrIncomplete);
		await tick();

		expect(dialog().querySelectorAll('.junk-row').length).toBe(2);
		expect(dialog().textContent).toMatch(/неполн\.|partial/);
		expect(dialog().querySelector('.fj-foot button')).toBeNull();

		// 2) Полноценный лучший результат появляется и применяется без потери правки профилей.
		const bestAwg = {
			signatureProfile: 'stun',
			jc: 6,
			jmin: 30,
			jmax: 90,
			i1: '<b 0xabcd>',
		};
		const validStatus: WarpFindJunkStatus = {
			runId: 2,
			running: false,
			attempt: 1,
			maxAttempts: 8,
			thresholdPct: 95,
			attempts: [
				{
					attempt: 1,
					awg: bestAwg,
					profile: 'stun',
					working: 14,
					scanned: 15,
					total: 15,
					pct: 93,
					durationMs: 2200,
				},
			],
			best: {
				attempt: 1,
				awg: bestAwg,
				profile: 'stun',
				working: 14,
				scanned: 15,
				total: 15,
				pct: 93,
				durationMs: 2200,
			},
		};
		api.warpscoutFindJunkApply.mockResolvedValue(bestAwg);
		api.warpscoutState.mockResolvedValue(state({ awg: bestAwg }, { findJunk: { ...validStatus, applied: true, appliedAttempt: 1 } }));

		warpFindJunkPush.set(validStatus);
		await tick();

		const applyBtn = dialog().querySelector<HTMLButtonElement>('.fj-foot button');
		expect(applyBtn).not.toBeNull();
		await fireEvent.click(applyBtn!);

		await waitFor(() => expect(api.warpscoutFindJunkApply).toHaveBeenCalledTimes(1));
		await waitFor(() => expect(chip(container, 0).textContent).toContain('stun'));
		expect(chip(container, 0).textContent).toContain('Jc 6');
		// Черновик автопилота остался несохранённым.
		expect(container.querySelector('.save-bar')).not.toBeNull();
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

		const view = render(WarpScoutTab);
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

	it('lets user select another usable find-junk attempt row and pass its attempt number on apply', async () => {
		const a1 = {
			attempt: 1,
			awg: { signatureProfile: 'stun', jc: 5, jmin: 20, jmax: 70, i1: '<b 0x11>' },
			profile: 'stun',
			working: 14,
			scanned: 15,
			total: 15,
			pct: 93,
			durationMs: 2000,
		};
		const a2 = {
			attempt: 2,
			awg: { signatureProfile: 'dns', jc: 6, jmin: 30, jmax: 90, i1: '<b 0x22>' },
			profile: 'dns',
			domain: 'gosuslugi.ru',
			working: 13,
			scanned: 15,
			total: 15,
			pct: 87,
			durationMs: 2100,
		};
		const fj: WarpFindJunkStatus = {
			runId: 10,
			running: false,
			attempt: 2,
			maxAttempts: 4,
			thresholdPct: 95,
			attempts: [a1, a2],
			best: a1,
			applied: true,
			appliedAttempt: 1,
		};
		const initial = state({ awg: a1.awg }, { findJunk: fj });
		const { container } = await mount(initial);

		await fireEvent.click(chip(container, 0));
		const dialog = container.querySelector('[role="dialog"]')!;
		const rows = dialog.querySelectorAll<HTMLButtonElement>('.junk-row');
		expect(rows).toHaveLength(2);
		expect(rows[1].disabled).toBe(false);
		expect(dialog.querySelector('.fj-foot button')).toBeNull();

		await fireEvent.click(rows[1]);
		const applySelBtn = await waitFor(() => {
			const btn = dialog.querySelector<HTMLButtonElement>('.fj-foot button');
			expect(btn).not.toBeNull();
			return btn!;
		});
		expect(applySelBtn.disabled).toBe(false);

		api.warpscoutFindJunkApply.mockResolvedValueOnce(a2.awg);
		api.warpscoutState.mockResolvedValueOnce(state({ awg: a2.awg }, { findJunk: { ...fj, appliedAttempt: 2 } }));
		await fireEvent.click(applySelBtn);

		await waitFor(() => expect(api.warpscoutFindJunkApply).toHaveBeenCalledTimes(1));
		expect(api.warpscoutFindJunkApply).toHaveBeenCalledWith(
			expect.objectContaining({
				attempt: 2,
			}),
		);
	});

	it('keeps find-junk form fields and the picked attempt after the drawer is closed and reopened', async () => {
		const attempt = (n: number) => ({
			attempt: n,
			awg: { signatureProfile: 'stun', jc: 4 + n, jmin: 20, jmax: 70 },
			profile: 'stun',
			working: 15 - n,
			scanned: 15,
			total: 15,
			pct: 95 - n,
			durationMs: 2000,
		});
		const fj: WarpFindJunkStatus = {
			runId: 5,
			running: false,
			attempt: 2,
			maxAttempts: 8,
			thresholdPct: 95,
			attempts: [attempt(1), attempt(2)],
			best: attempt(1),
		};
		const { container } = await mount(state({}, { findJunk: fj }));
		const numInputs = () =>
			container.querySelectorAll<HTMLInputElement>('.findjunk-box input[type="number"]');
		const rows = () => container.querySelectorAll<HTMLButtonElement>('.junk-row');
		const pressed = () => [...rows()].map((b) => b.getAttribute('aria-pressed'));
		const reopen = async () => {
			await fireEvent.click(container.querySelector<HTMLElement>('.drawer .drawer-close button')!);
			await waitFor(() => expect(container.querySelector('.drawer')).toBeNull());
			await fireEvent.click(chip(container, 0));
		};

		await fireEvent.click(chip(container, 0));
		await fireEvent.input(numInputs()[0], { target: { value: '7' } });
		await fireEvent.input(numInputs()[1], { target: { value: '80' } });
		await fireEvent.click(rows()[1]);
		expect(pressed()).toEqual(['false', 'true']);

		await reopen();
		expect([...numInputs()].map((i) => i.value)).toEqual(['7', '80']);
		expect(pressed()).toEqual(['false', 'true']);

		// Новый запуск сбрасывает выбор попытки, но не параметры формы.
		warpFindJunkPush.set({ ...fj, runId: 6 });
		await tick();
		expect(pressed()).toEqual(['true', 'false']);
		expect(numInputs()[0].value).toBe('7');
	});

	it('switches the AWG drawer to find-junk when a run starts, once per run', async () => {
		const { container } = await mount(state());
		await fireEvent.click(chip(container, 0));
		const tab = (name: string) => screen.getByRole('button', { name });
		const pressed = () =>
			['Параметры', 'Подбор find-junk'].map((n) => tab(n).getAttribute('aria-pressed'));
		expect(pressed()).toEqual(['true', 'false']);

		const run: WarpFindJunkStatus = {
			runId: 1,
			running: true,
			attempt: 1,
			maxAttempts: 8,
			thresholdPct: 95,
			attempts: [],
		};
		warpFindJunkPush.set(run);
		await tick();
		expect(pressed()).toEqual(['false', 'true']);

		// Вернулись на «Параметры» — события того же запуска назад не уводят.
		await fireEvent.click(tab('Параметры'));
		warpFindJunkPush.set({ ...run, attempt: 2 });
		await tick();
		expect(pressed()).toEqual(['true', 'false']);

		// Запуск закончился, начался следующий — снова «Подбор».
		warpFindJunkPush.set({ ...run, running: false });
		await tick();
		warpFindJunkPush.set({ ...run, runId: 2 });
		await tick();
		expect(pressed()).toEqual(['false', 'true']);
	});

	it('hides the inactive section on mobile', async () => {
		const { container } = await mount(acctState());
		const hidden = () =>
			['.col-scanner', '.col-autopilot'].map((sel) =>
				container.querySelector(sel)!.classList.contains('mobile-hidden'),
			);
		expect(hidden()).toEqual([false, true]);
		const buttons = container.querySelectorAll<HTMLButtonElement>('.mobile-section-bar button');
		await fireEvent.click(buttons[2]);
		expect(hidden()).toEqual([true, false]);
		await fireEvent.click(buttons[0]);
		expect(hidden()).toEqual([false, true]);
	});

	it('switches the left column between WARP scanner and ProtonVPN', async () => {
		const { container } = await mount(acctState());
		const proton = () => [...container.querySelectorAll('h3')].some((h) => h.textContent?.trim() === 'ProtonVPN');
		expect(proton()).toBe(false);
		const mobile = container.querySelectorAll<HTMLButtonElement>('.mobile-section-bar button');
		await fireEvent.click(mobile[1]);
		expect(proton()).toBe(true);
		const source = container.querySelectorAll<HTMLButtonElement>('.source-bar button');
		await fireEvent.click(source[0]);
		expect(proton()).toBe(false);
		expect(container.querySelector('.col-scanner')!.classList.contains('mobile-hidden')).toBe(false);
	});

	it('displays AWG 3.1 badge when DisableCookies toggle is enabled', async () => {
		const { container } = await mount(state({}, { supportsAsc3: true, supportsKernelAwg31: true }));
		await fireEvent.click(chip(container, 0));
		const dialog = container.querySelector('[role="dialog"]')!;

		const cookiesCheckbox = dialog.querySelector<HTMLInputElement>(
			'input[type="checkbox"]:checked, .awg3-box input[type="checkbox"]',
		);
		expect(cookiesCheckbox).not.toBeNull();
		const checkboxes = [...dialog.querySelectorAll<HTMLInputElement>('.awg3-box input[type="checkbox"]')];
		// Checkboxes: [0]=timingJitter, [1]=contentPadding, [2]=disableCookies, [3]=randomTrailers
		expect(checkboxes.length).toBeGreaterThanOrEqual(4);
		await fireEvent.click(checkboxes[2]);
		await tick();

		expect(chip(container, 0).textContent).toContain('3.1');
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

	it('allows importing an account from the CTA modal and calls warpscoutImportAccount', async () => {
		const initial = state();
		api.warpscoutImportAccount.mockResolvedValue({
			id: 'imported-1234',
			warpPlus: false,
			accountType: 'imported',
			hasToken: false,
			imported: true,
			addressV4: '172.16.0.2',
			publicKey: 'pub-imp',
			peerPublicKey: 'peer-1',
			createdAt: '2026-11-23T10:00:00Z',
		});
		const view = await mount(initial);

		const openBtn = await screen.findByRole('button', { name: 'Импорт / прокси' });
		await fireEvent.click(openBtn);

		const textarea = await waitFor(() => view.container.ownerDocument.querySelector<HTMLTextAreaElement>('#warp-import-raw')!);
		await fireEvent.input(textarea, {
			target: { value: '[Interface]\nPrivateKey = privkey\nAddress = 172.16.0.2/32\n' },
		});

		const submitBtn = await screen.findByRole('button', { name: 'Импортировать' });
		await fireEvent.click(submitBtn);

		await waitFor(() => expect(api.warpscoutImportAccount).toHaveBeenCalledTimes(1));
		expect(api.warpscoutImportAccount).toHaveBeenCalledWith('[Interface]\nPrivateKey = privkey\nAddress = 172.16.0.2/32');
	});

	it('allows registering through custom proxyUrl and relayUrl options, warns on relay, and clears credentials', async () => {
		const initial = state();
		api.warpscoutRegister.mockResolvedValue({
			id: 'reg-1',
			warpPlus: false,
			accountType: 'free',
			hasToken: true,
			imported: false,
			addressV4: '172.16.0.2',
			publicKey: 'pub-reg',
			peerPublicKey: 'peer-1',
			createdAt: '2026-11-23T10:00:00Z',
		});
		const view = await mount(initial);

		const openBtn = await screen.findByRole('button', { name: 'Импорт / прокси' });
		await fireEvent.click(openBtn);

		const proxyTabBtn = await screen.findByRole('button', { name: 'Прокси / Relay' });
		await fireEvent.click(proxyTabBtn);

		await screen.findByText(/сторонний HTTP-relay видит запросы регистрации/i);
		const proxyInput = await waitFor(() => view.container.ownerDocument.querySelector<HTMLInputElement>('#warp-proxy-url')!);
		const relayInput = view.container.ownerDocument.querySelector<HTMLInputElement>('#warp-relay-url')!;
		await fireEvent.input(proxyInput, { target: { value: 'socks5://alice:topsecret@127.0.0.1:1080' } });
		await fireEvent.input(relayInput, { target: { value: 'https://warp-relay.example.com' } });

		const regBtns = await screen.findAllByRole('button', { name: 'Зарегистрировать' });
		const submitBtn = regBtns.at(-1)!;
		await fireEvent.click(submitBtn);

		await waitFor(() => expect(api.warpscoutRegister).toHaveBeenCalledTimes(1));
		expect(api.warpscoutRegister).toHaveBeenCalledWith({
			proxyUrl: 'socks5://alice:topsecret@127.0.0.1:1080',
			relayUrl: 'https://warp-relay.example.com',
		});

		// Reopening modal shows credentials cleared.
		await fireEvent.click(await screen.findByRole('button', { name: 'Импорт / прокси' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Прокси / Relay' }));
		const reopenedProxy = await waitFor(() => view.container.ownerDocument.querySelector<HTMLInputElement>('#warp-proxy-url')!);
		const reopenedRelay = view.container.ownerDocument.querySelector<HTMLInputElement>('#warp-relay-url')!;
		expect(reopenedProxy.value).toBe('');
		expect(reopenedRelay.value).toBe('');
	});

	it('does not promise to keep WARP+ when registering over an account via relay', async () => {
		const view = await mount(acctState());
		await fireEvent.click(chip(view.container, 0));
		await fireEvent.click(await screen.findByRole('button', { name: 'Импорт / прокси' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Прокси / Relay' }));
		const doc = view.container.ownerDocument;
		const relayInput = await waitFor(() => doc.querySelector<HTMLInputElement>('#warp-relay-url')!);
		await fireEvent.input(relayInput, { target: { value: 'https://warp-relay.example.com' } });
		await fireEvent.click(await screen.findByRole('button', { name: 'Зарегистрировать' }));
		await screen.findByText(/Лицензия WARP\+ на неё не переносится/);
		expect(screen.queryByText(/с сохранением WARP\+/)).toBeNull();
		expect(api.warpscoutRegister).not.toHaveBeenCalled();
	});

	it('promises to keep WARP+ when reissuing via proxy only', async () => {
		const view = await mount(acctState());
		await fireEvent.click(chip(view.container, 0));
		await fireEvent.click(await screen.findByRole('button', { name: 'Импорт / прокси' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Прокси / Relay' }));
		const doc = view.container.ownerDocument;
		const proxyInput = await waitFor(() => doc.querySelector<HTMLInputElement>('#warp-proxy-url')!);
		await fireEvent.input(proxyInput, { target: { value: 'socks5://127.0.0.1:1080' } });
		await fireEvent.click(await screen.findByRole('button', { name: 'Зарегистрировать' }));
		await screen.findByText(/с сохранением WARP\+/);
		expect(screen.queryByText(/Лицензия WARP\+ на неё не переносится/)).toBeNull();
	});

	it('requires confirmation before overwriting an existing account on import', async () => {
		const initial = acctState();
		api.warpscoutImportAccount.mockResolvedValue({
			...initial.account!,
			id: 'imported-new',
			accountType: 'imported',
			hasToken: false,
			imported: true,
		});
		const view = await mount(initial);

		await fireEvent.click(chip(view.container, 0));
		await fireEvent.click(await screen.findByRole('button', { name: 'Импорт / прокси' }));

		const textarea = await waitFor(() => view.container.ownerDocument.querySelector<HTMLTextAreaElement>('#warp-import-raw')!);
		await fireEvent.input(textarea, {
			target: { value: '[Interface]\nPrivateKey = privnew\nAddress = 172.16.0.9/32\n' },
		});

		await fireEvent.click(await screen.findByRole('button', { name: 'Импортировать' }));
		expect(api.warpscoutImportAccount).not.toHaveBeenCalled();
		await screen.findByText('Заменить текущую учётную запись WARP?');

		const importButtons = await screen.findAllByRole('button', { name: 'Импортировать' });
		await fireEvent.click(importButtons.at(-1)!);
		await waitFor(() => expect(api.warpscoutImportAccount).toHaveBeenCalledTimes(1));
	});

	it('locks reissue and delete controls when primary account key is in use by a tunnel', async () => {
		const initial: WarpScoutState = {
			...acctState(),
			accountKeyInUseBy: 'WARP Live',
		};
		const { container } = await mount(initial);

		await fireEvent.click(chip(container, 0));
		await screen.findByText(/Ключ этого аккаунта используется туннелем «WARP Live»/);

		const reissueBtn = await screen.findByRole('button', { name: 'Перевыпустить' });
		const deleteBtn = await screen.findByRole('button', { name: 'Удалить' });
		expect(reissueBtn.hasAttribute('disabled')).toBe(true);
		expect(deleteBtn.hasAttribute('disabled')).toBe(true);

		// Confirmation message on import explains that the old Cloudflare registration stays active.
		await fireEvent.click(await screen.findByRole('button', { name: 'Импорт / прокси' }));
		const textarea = await waitFor(() => container.ownerDocument.querySelector<HTMLTextAreaElement>('#warp-import-raw')!);
		await fireEvent.input(textarea, {
			target: { value: '[Interface]\nPrivateKey = privnew\nAddress = 172.16.0.9/32\n' },
		});
		await fireEvent.click(await screen.findByRole('button', { name: 'Импортировать' }));
		await screen.findByText(/Регистрация старого ключа в Cloudflare сохранится, так как его использует туннель «WARP Live»/);
	});

	it('locks reissue, delete, and proxy registration when accountKeyCheckError is reported', async () => {
		const initial: WarpScoutState = {
			...acctState(),
			accountKeyCheckError: 'rci unavailable',
		};
		const { container } = await mount(initial);

		await fireEvent.click(chip(container, 0));
		await screen.findByText(/Не удалось проверить занятость ключа \(rci unavailable\)/);

		const reissueBtn = await screen.findByRole('button', { name: 'Перевыпустить' });
		const deleteBtn = await screen.findByRole('button', { name: 'Удалить' });
		expect(reissueBtn.hasAttribute('disabled')).toBe(true);
		expect(deleteBtn.hasAttribute('disabled')).toBe(true);

		await fireEvent.click(await screen.findByRole('button', { name: 'Импорт / прокси' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Прокси / Relay' }));
		await screen.findByText(/Не удалось проверить занятость ключа \(rci unavailable\)/);
		const proxyInput = await waitFor(() => container.ownerDocument.querySelector<HTMLInputElement>('#warp-proxy-url')!);
		await fireEvent.input(proxyInput, { target: { value: 'socks5://127.0.0.1:1080' } });
		const regBtns = await screen.findAllByRole('button', { name: 'Зарегистрировать' });
		expect(regBtns.at(-1)!.hasAttribute('disabled')).toBe(true);
	});

	it('hides WARP+ license binding and shows no-token hint for imported tokenless account', async () => {
		const base = acctState();
		const initial: WarpScoutState = {
			...base,
			account: {
				...base.account!,
				id: 'imported-abc',
				accountType: 'imported',
				hasToken: false,
				imported: true,
			},
		};
		const { container } = await mount(initial);

		await fireEvent.click(chip(container, 0));
		await screen.findByText('Аккаунт импортирован из .conf без токена Cloudflare — привязка WARP+ недоступна.');
		expect(container.querySelector('#warp-license')).toBeNull();
	});

	it('shows warning toast and unverified status when license PUT succeeded but GET could not verify tier', async () => {
		const initial = acctState();
		const unverifiedAcct = {
			...initial.account!,
			warpPlus: false,
			accountType: '',
			licenseUnverified: true,
		};
		api.warpscoutLicense.mockResolvedValue(unverifiedAcct);

		const { container } = await mount(initial);
		api.warpscoutState.mockResolvedValue({ ...initial, account: unverifiedAcct });

		await fireEvent.click(chip(container, 0));
		const input = await waitFor(() => container.querySelector<HTMLInputElement>('#warp-license')!);
		await fireEvent.input(input, { target: { value: '1111-2222-3333' } });
		await fireEvent.click(await screen.findByRole('button', { name: 'Привязать' }));

		await waitFor(() => expect(api.warpscoutLicense).toHaveBeenCalledWith('1111-2222-3333'));
		await waitFor(() => {
			const list = get(notifications);
			expect(list.some((n) => n.type === 'warning' && n.message.includes('подтвердить тариф WARP+ не удалось'))).toBe(true);
		});
		await screen.findByText('WARP (проверить)');
		await screen.findByText('тариф не подтверждён');
		await screen.findByText(/Ключ лицензии уже отправлен в Cloudflare/);
	});

	it('shows warning toast when Cloudflare keeps free tier after binding license', async () => {
		const initial = acctState();
		api.warpscoutLicense.mockResolvedValue({
			...initial.account!,
			warpPlus: false,
			accountType: 'free',
			licenseUnverified: false,
		});

		const { container } = await mount(initial);
		await fireEvent.click(chip(container, 0));
		const input = await waitFor(() => container.querySelector<HTMLInputElement>('#warp-license')!);
		await fireEvent.input(input, { target: { value: 'free-key-1' } });
		await fireEvent.click(await screen.findByRole('button', { name: 'Привязать' }));

		await waitFor(() => {
			const list = get(notifications);
			expect(list.some((n) => n.type === 'warning' && n.message.includes('WARP Free'))).toBe(true);
		});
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
			const view = render(WarpScoutTab);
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

	it('renders MASQUE protocol install flow and managed MASQUE tunnels card', async () => {
		api.warpscoutUsqueInstall.mockResolvedValue({
			available: true,
			path: '/opt/sbin/usque',
			pinnedVersion: '4.2.1',
			installAvailable: true,
			installing: false,
			supportsTun: true,
		});
		api.warpscoutMasqueStop.mockResolvedValue({
			id: 'masque-1',
			name: 'WARP MASQUE HEL',
			enabled: false,
			running: false,
			opkgIndex: 12,
			iface: 'opkgtun12',
			ndmsName: 'OpkgTun12',
			addressV4: '172.16.0.2',
			endpoint: '162.159.198.1:443',
			masque: { transport: 'http3', sni: 'yandex.ru', port: 443 },
			warpPlus: false,
			createdAt: '2026-12-02T10:00:00Z',
		});

		const initial = state(
			{},
			{
				usque: {
					available: false,
					pinnedVersion: '4.2.1',
					installAvailable: true,
					installing: false,
					supportsTun: true,
				},
				masqueTunnels: [
					{
						id: 'masque-1',
						name: 'WARP MASQUE HEL',
						enabled: true,
						running: true,
						opkgIndex: 12,
						iface: 'opkgtun12',
						ndmsName: 'OpkgTun12',
						addressV4: '172.16.0.2',
						endpoint: '162.159.198.1:443',
						masque: { transport: 'http3', sni: 'yandex.ru', port: 443 },
						warpPlus: false,
						createdAt: '2026-12-02T10:00:00Z',
					},
				],
			},
		);

		await mount(initial);
		expect(screen.getByText('WARP MASQUE HEL')).toBeTruthy();
		expect(screen.getByText('OpkgTun12')).toBeTruthy();

		const masqueTabBtn = screen.getAllByRole('button', { name: 'MASQUE' })[0];
		await fireEvent.click(masqueTabBtn);

		const installBtn = await screen.findByRole('button', { name: 'Установить usque' });
		await fireEvent.click(installBtn);
		await waitFor(() => expect(api.warpscoutUsqueInstall).toHaveBeenCalledTimes(1));

		const stopButtons = screen.getAllByRole('button', { name: 'Остановить' });
		await fireEvent.click(stopButtons[0]);
		await waitFor(() => expect(api.warpscoutMasqueStop).toHaveBeenCalledWith('masque-1'));
	});

	it('allows stopping a reconnecting MASQUE tunnel (enabled=true, running=false) from WarpMasqueTunnelsCard', async () => {
		api.warpscoutMasqueStop.mockResolvedValue({
			id: 'masque-retry',
			name: 'WARP MASQUE Retry',
			enabled: false,
			running: false,
			opkgIndex: 13,
			iface: 'opkgtun13',
			ndmsName: 'OpkgTun13',
			addressV4: '172.16.0.3',
			endpoint: '162.159.198.1:443',
			masque: { transport: 'http3', sni: 'yandex.ru', port: 443 },
			warpPlus: false,
			createdAt: '2026-12-02T10:00:00Z',
		});

		const initial = state(
			{},
			{
				masqueTunnels: [
					{
						id: 'masque-retry',
						name: 'WARP MASQUE Retry',
						enabled: true,
						running: false,
						opkgIndex: 13,
						iface: 'opkgtun13',
						ndmsName: 'OpkgTun13',
						addressV4: '172.16.0.3',
						endpoint: '162.159.198.1:443',
						masque: { transport: 'http3', sni: 'yandex.ru', port: 443 },
						warpPlus: false,
						lastError: 'handshake timeout',
						createdAt: '2026-12-02T10:00:00Z',
					},
				],
			},
		);

		await mount(initial);
		expect(screen.getByText('Подключение…')).toBeTruthy();
		const stopBtn = screen.getByRole('button', { name: 'Остановить' });
		await fireEvent.click(stopBtn);
		await waitFor(() => expect(api.warpscoutMasqueStop).toHaveBeenCalledWith('masque-retry'));
	});

	it('treats stale non-MASQUE hit as non-MASQUE when scanner protocol is switched to MASQUE', async () => {
		const targets = [
			{
				mode: 'kernel' as const,
				id: 'awg9',
				name: 'WARP HEL',
				iface: 'awg9',
				endpoint: '162.159.193.9:2408',
				isWarp: true,
				running: true,
				protected: false,
			},
			{
				mode: 'masque' as const,
				id: 'masque-1',
				name: 'WARP MASQUE',
				iface: 'opkgtun12',
				endpoint: '162.159.198.1:443',
				isWarp: true,
				running: true,
				masque: { transport: 'http3' as const, sni: 'yandex.ru', port: 443 },
			},
		];
		const initial: WarpScoutState = {
			...acctState(),
			scan: {
				running: false,
				total: 1,
				done: 1,
				hits: [
					{
						endpoint: '162.159.193.10:2408',
						handshakeMs: 21,
						pingMs: 39,
						colo: 'HEL',
						loc: 'FI',
						warp: 'on',
						tgOk: true,
					},
				],
			},
		};

		api.warpscoutState.mockResolvedValue(initial);
		api.warpscoutTargets.mockResolvedValue(targets);
		api.warpscoutApply.mockResolvedValue({
			tunnel: targets[0],
		});

		const view = render(WarpScoutTab);
		await waitFor(() => expect(view.container.querySelector('.top-bar')).not.toBeNull());

		// Переключаем пилюлю сканера на MASQUE при старом AWG-результате в таблице.
		const masqueTabBtn = screen.getAllByRole('button', { name: 'MASQUE' })[0];
		await fireEvent.click(masqueTabBtn);

		const createButtons = await screen.findAllByRole('button', { name: 'Создать' });
		await fireEvent.click(createButtons[0]);

		// Модалка должна открыться для обычного AWG/WG, а не MASQUE.
		expect(screen.getByRole('button', { name: 'Kernel AWG' })).toBeTruthy();
		expect(screen.queryByText(/OpkgTun/i)).toBeNull();
		const modalCreateButtons = await screen.findAllByRole('button', { name: 'Создать' });
		await fireEvent.click(modalCreateButtons.at(-1)!);

		await waitFor(() =>
			expect(api.warpscoutApply).toHaveBeenCalledWith(
				expect.objectContaining({
					action: 'create',
					mode: 'kernel',
					protocol: 'awg',
					masque: undefined,
				}),
			),
		);

		// Проверяем и модалку «Подменить» для того же старого non-MASQUE результата.
		const swapButtons = await screen.findAllByRole('button', { name: 'Подменить' });
		await fireEvent.click(swapButtons[0]);
		const modalSwapButtons = await screen.findAllByRole('button', { name: 'Подменить' });
		await fireEvent.click(modalSwapButtons.at(-1)!);

		await waitFor(() =>
			expect(api.warpscoutApply).toHaveBeenLastCalledWith(
				expect.objectContaining({
					action: 'swap',
					mode: 'kernel',
					targetId: 'awg9',
					protocol: 'awg',
					masque: undefined,
				}),
			),
		);

		// Проверяем, что экспорт .conf со старой non-MASQUE строки при активной пилюле MASQUE уходит с protocol='awg'.
		api.warpscoutExport.mockResolvedValueOnce({
			filename: 'warp-hel-awg.conf',
			content: '[Interface]\nPrivateKey = x\n',
		});
		const origCreateUrl = URL.createObjectURL;
		const origRevokeUrl = URL.revokeObjectURL;
		URL.createObjectURL = vi.fn(() => 'blob:mock-r2');
		URL.revokeObjectURL = vi.fn();
		const clickSpy = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});
		try {
			const moreBtn = view.container.querySelector<HTMLButtonElement>('.actions-desktop .row-more-btn')!;
			await fireEvent.click(moreBtn);
			await fireEvent.click(await screen.findByRole('button', { name: 'Скачать .conf' }));
			await waitFor(() =>
				expect(api.warpscoutExport).toHaveBeenCalledWith({
					endpoint: '162.159.193.10:2408',
					colo: 'HEL',
					protocol: 'awg',
				}),
			);
		} finally {
			clickSpy.mockRestore();
			URL.createObjectURL = origCreateUrl;
			URL.revokeObjectURL = origRevokeUrl;
		}
	});

	it('allows changing cascade via route in WARP swap modal and displays via badge on profile card', async () => {
		const initial = acctState();
		initial.config.profiles = [
			{
				...profile('nat1'),
				name: 'WARP Cascade',
				targetMode: 'native',
				targetId: 'nwg1',
			},
		];
		initial.scan = {
			running: false,
			total: 1,
			done: 1,
			hits: [
				{
					endpoint: '162.159.193.20:2408',
					handshakeMs: 18,
					pingMs: 28,
					colo: 'ARN',
					loc: 'SE',
					warp: 'on',
					tgOk: true,
				},
			],
		};

		api.warpscoutState.mockResolvedValue(initial);
		api.warpscoutTargets.mockResolvedValue([
			{
				mode: 'native',
				id: 'nwg1',
				name: 'WARP Native',
				iface: 'nwg1',
				endpoint: '162.159.192.1:2408',
				isWarp: true,
				running: true,
				protected: false,
				viaIface: 'opkgtun10',
				viaMode: 'masque',
				viaTunnelId: 'masque1',
				viaLabel: 'WARP MASQUE DME',
			},
			{
				mode: 'masque',
				id: 'masque1',
				name: 'WARP MASQUE DME',
				iface: 'opkgtun10',
				endpoint: '162.159.198.2:443',
				isWarp: true,
				running: true,
				protected: false,
			},
		]);
		api.warpscoutApply.mockResolvedValue({ action: 'swap' });

		const view = render(WarpScoutTab);
		await waitFor(() => expect(view.container.textContent).toContain('через WARP MASQUE DME'));

		const swapButtons = await screen.findAllByRole('button', { name: 'Подменить' });
		await fireEvent.click(swapButtons[0]);

		const dialog = await waitFor(() => {
			const el = document.body.querySelector('[role="dialog"]');
			expect(el).not.toBeNull();
			return el!;
		});
		const triggers = dialog.querySelectorAll<HTMLButtonElement>('button[aria-haspopup="listbox"]');
		const viaTrigger = triggers[1];
		expect(viaTrigger).toBeTruthy();
		await fireEvent.click(viaTrigger);
		await fireEvent.click(await screen.findByText('Напрямую через WAN'));

		const modalSwapButtons = await screen.findAllByRole('button', { name: 'Подменить' });
		await fireEvent.click(modalSwapButtons.at(-1)!);

		await waitFor(() =>
			expect(api.warpscoutApply).toHaveBeenCalledWith(
				expect.objectContaining({
					action: 'swap',
					mode: 'native',
					targetId: 'nwg1',
					setVia: true,
				}),
			),
		);
	});

	it('switches cascade route in WarpProfileEditor and snaps back on API failure', async () => {
		const outerWarp = {
			mode: 'native' as const,
			id: 'warp0',
			name: 'WARP HEL',
			iface: 'nwg3',
			endpoint: '162.159.192.1:2408',
			isWarp: true,
			running: true,
			protected: false,
		};
		const masqueOuter = {
			mode: 'masque' as const,
			id: 'masque1',
			name: 'WARP MASQUE DME',
			iface: 'opkgtun10',
			endpoint: '162.159.198.2:443',
			isWarp: true,
			running: true,
			protected: false,
		};
		const nativeWarp = {
			mode: 'native' as const,
			id: 'nwg1',
			name: 'WARP Cascade',
			iface: 'nwg1',
			endpoint: '162.159.193.10:2408',
			isWarp: true,
			running: true,
			protected: false,
			viaIface: 'nwg3',
			viaMode: 'native' as const,
			viaTunnelId: 'warp0',
			viaLabel: 'WARP HEL',
		};
		const ontargetschanged = vi.fn().mockResolvedValue(undefined);
		api.warpscoutSetTunnelVia.mockResolvedValue({ ...nativeWarp, viaIface: 'opkgtun10', viaMode: 'masque', viaTunnelId: 'masque1', viaLabel: 'WARP MASQUE DME' });

		const prof: WarpProfile = {
			id: 'p-via',
			name: 'WARP Cascade',
			enabled: true,
			targetMode: 'native',
			targetId: 'nwg1',
			filters: defaultFilters(0),
			checkIntervalSec: 60,
			failThreshold: 2,
			cooldownSec: 120,
		};

		const view = render(WarpProfileEditor, {
			profile: prof,
			targets: [outerWarp, masqueOuter, nativeWarp],
			idPrefix: 'p-via',
			ontargetschanged,
		});

		const viaTrigger = view.container.querySelectorAll<HTMLButtonElement>('button[aria-haspopup="listbox"]')[1];
		expect(viaTrigger).toBeTruthy();
		expect(viaTrigger.textContent).toContain('WARP HEL');

		await fireEvent.click(viaTrigger);
		await fireEvent.click(await screen.findByText('Через WARP MASQUE DME (opkgtun10)'));
		await waitFor(() => {
			expect(api.warpscoutSetTunnelVia).toHaveBeenCalledWith({
				mode: 'native',
				targetId: 'nwg1',
				viaMode: 'masque',
				viaId: 'masque1',
			});
			expect(ontargetschanged).toHaveBeenCalledTimes(1);
		});

		api.warpscoutSetTunnelVia.mockRejectedValueOnce(new Error('ndms busy'));
		await fireEvent.click(viaTrigger);
		await fireEvent.click(await screen.findByRole('option', { name: 'Напрямую через WAN' }));
		await waitFor(() => expect(viaTrigger.textContent).toContain('WARP HEL'));
	});
});
