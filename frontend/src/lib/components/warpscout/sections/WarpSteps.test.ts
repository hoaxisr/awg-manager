import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { get } from 'svelte/store';
import { tick } from 'svelte';
import { notifications } from '$lib/stores/notifications';
import { systemInfo } from '$lib/stores/system';
import { warpScanPush } from '$lib/stores/warpscout';
import { m } from '$lib/i18n';
import type { SystemInfo } from '$lib/types';
import type {
	WarpAccount,
	WarpAWGParams,
	WarpHit,
	WarpProfile,
	WarpScanStatus,
	WarpScoutState,
	WarpTunnelRef,
} from '$lib/types/warpscout';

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
	warpscoutScanStart: vi.fn(),
	warpscoutScanStop: vi.fn(),
	warpscoutApply: vi.fn(),
	warpscoutExport: vi.fn(),
	warpscoutRegister: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));

const nav = await vi.hoisted(async () => {
	const { writable } = await import('svelte/store');
	return { page: writable({ url: new URL('http://router/free-vpn') }), goto: vi.fn() };
});
vi.mock('$app/stores', () => ({ page: nav.page }));
vi.mock('$app/navigation', () => ({ goto: nav.goto }));

import { createFreeVpnState, type FreeVpnState } from '../freeVpnState.svelte';
import WarpSteps from './WarpSteps.svelte';
import { expectEditorDescription, expectFieldHelp } from '../fieldHelp.test-helper';
import { defaultFilters } from '../warpscoutUi';

const ACCOUNT: WarpAccount = {
	id: 'dev-1',
	warpPlus: false,
	accountType: 'free',
	addressV4: '172.16.0.2',
	addressV6: '',
	publicKey: 'pub-1',
	peerPublicKey: 'peer-1',
	createdAt: '2026-11-12T10:00:00Z',
};

function hit(over: Partial<WarpHit> = {}): WarpHit {
	return {
		endpoint: '162.159.192.1:2408',
		handshakeMs: 25,
		pingMs: 25,
		colo: 'HEL',
		loc: 'FI',
		warp: 'on',
		tgOk: true,
		...over,
	};
}

function scoutState(over: Partial<WarpScoutState> = {}): WarpScoutState {
	return {
		engine: { path: '/opt/sbin/awgm-warpscout', available: true },
		account: ACCOUNT,
		accountUnreadable: false,
		defaultWan: 'ppp0',
		routes: [],
		config: {
			profileMode: 'single',
			profiles: [],
			awg: { signatureProfile: 'quic_initial', jc: 4, jmin: 40, jmax: 70 },
		},
		scan: { running: false, total: 0, done: 0, hits: [] },
		watch: [],
		stats: [],
		history: [],
		usedIpv4: ['172.16.0.2'],
		...over,
	};
}

function withHits(hits: WarpHit[], over: Partial<WarpScoutState> = {}): WarpScoutState {
	return scoutState({ scan: { running: false, owner: 'manual', total: hits.length, done: hits.length, hits }, ...over });
}

const KERNEL_TARGET: WarpTunnelRef = {
	mode: 'kernel',
	id: 'k1',
	name: 'WARP HEL',
	iface: 'awg1',
	endpoint: '162.159.192.9:2408',
	addressV4: '172.16.0.2',
	isWarp: true,
	running: true,
	protected: false,
};

const NATIVE_TARGET: WarpTunnelRef = { ...KERNEL_TARGET, mode: 'native', id: 'nat1', name: 'WARP Native', iface: 'nwg0' };

let stop: (() => void) | null = null;

async function mount(over: Partial<WarpScoutState> = {}, targets: WarpTunnelRef[] = []): Promise<FreeVpnState> {
	const st = createFreeVpnState();
	const s = scoutState(over);
	st.ws = s;
	api.warpscoutState.mockResolvedValue(s);
	api.warpscoutTargets.mockResolvedValue(targets);
	stop = st.start();
	render(WarpSteps, { st });
	await waitFor(() => expect(st.targetsPending).toBe(false));
	return st;
}

const btn = (name: string | RegExp) => screen.getByRole<HTMLButtonElement>('button', { name });
const drawer = () => screen.getByRole('dialog');
const startBtn = () => btn(m.freevpn_search_start());

/** «Дополнительно» шага поиска. */
const advanced = () => document.querySelector<HTMLDetailsElement>('.step details.kv-more')!;
/** Изменённые условия поиска рядом с «Дополнительно». */
const conditions = () => advanced().querySelector('summary > .kv-muted')?.textContent?.trim();

async function openSettings(): Promise<void> {
	await fireEvent.click(advanced().querySelector('summary')!);
	expect(advanced().open).toBe(true);
}

const searchToggle = () => btn(`${m.freevpn_step_configure()}: ${m.freevpn_search_title()}`);
/** Имя действия шага в свёрнутом и развёрнутом виде. */
const collapse = (title: string) => btn(`${m.freevpn_step_collapse()}: ${title}`);
const nodesToggle = () => btn(`${m.freevpn_step_nodes()}: ${m.freevpn_step_tunnel()}`);
/** Шаг, развёрнутый как текущий. */
const currentStep = () => document.querySelector('section[aria-current="step"] h2')?.textContent;

describe('WarpSteps', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		notifications.clearAll();
		warpScanPush.set(null);
	});
	afterEach(() => {
		stop?.();
		stop = null;
		cleanup();
	});

	describe('search form', () => {
		it('locks the protocol, the limit and the filters while a search runs', async () => {
			await mount({ scan: { running: true, owner: 'manual', total: 10, done: 2, hits: [] } });
			expect(screen.getByRole('heading', { name: m.freevpn_search_title() })).toBeTruthy();
			expect(screen.getByLabelText<HTMLInputElement>('AmneziaWG').disabled).toBe(true);
			expect(screen.getByLabelText<HTMLInputElement>('WireGuard').disabled).toBe(true);
			expect(screen.getByLabelText<HTMLInputElement>(m.freevpn_search_count()).disabled).toBe(true);

			await openSettings();
			expect(screen.getByLabelText<HTMLInputElement>(m.warpscout_require_tg()).disabled).toBe(true);
			expect(document.querySelector<HTMLInputElement>('#scan-rtt')!.disabled).toBe(true);

			expect(btn(m.common_stop()).disabled).toBe(false);
			expect(screen.queryByRole('button', { name: m.freevpn_search_start() })).toBeNull();
		});

		it('hides field explanations behind «?» at the labels', async () => {
			await mount();
			expect(screen.getByLabelText<HTMLInputElement>(m.freevpn_search_count()).closest('[title]')).toBeNull();
			await expectFieldHelp(m.freevpn_route_label(), m.warpscout_route_pop_hint());
			await expectFieldHelp(m.freevpn_search_count(), m.warpscout_limit_title());
			await openSettings();
			expect(screen.queryByText('0 = ∞')).toBeNull();
			await expectFieldHelp(m.warpscout_max_rtt(), m.warpscout_max_rtt_hint());
			await fireEvent.click(screen.getByLabelText<HTMLInputElement>(m.warpscout_adaptive_label()));
			expect(screen.getByLabelText<HTMLInputElement>(m.warpscout_search_seconds()).closest('[title]')).toBeNull();
			await expectFieldHelp(m.warpscout_search_seconds(), m.warpscout_search_seconds_hint());
		});

		it('lines the filter toggles up with the fields: no spinner slot before the switch', async () => {
			await mount();
			await openSettings();
			const row = screen.getByLabelText<HTMLInputElement>(m.warpscout_require_tg()).closest('.toggle-group');
			expect(row?.querySelector('.toggle-spinner-slot')).toBeNull();
		});

		it('names only the changed search conditions next to «Дополнительно»', async () => {
			const st = await mount();
			expect(conditions()).toBeUndefined();

			await openSettings();
			await fireEvent.click(screen.getByLabelText<HTMLInputElement>(m.warpscout_require_tg()));
			expect(conditions()).toBe('TG ✓');

			st.scanFilters = { ...st.scanFilters, protocol: 'wg', excludeColos: ['WAW'], allowedCountries: ['NL', 'DE'] };
			await tick();
			expect(conditions()).toBe('WireGuard · искл. WAW · выход: NL, DE · TG ✓');
		});

		it('stops a manual search', async () => {
			api.warpscoutScanStop.mockResolvedValue({ ok: true });
			await mount({ scan: { running: true, owner: 'manual', total: 10, done: 2, hits: [] } });
			await fireEvent.click(btn(m.common_stop()));
			await waitFor(() => expect(api.warpscoutScanStop).toHaveBeenCalledTimes(1));
		});

		it('does not let the user stop the autopilot search and says why', async () => {
			await mount({ scan: { running: true, owner: 'autopilot', total: 10, done: 2, hits: [] } });
			expect(btn(m.common_stop()).disabled).toBe(true);
			expect(screen.getByText(m.freevpn_search_stop_auto_hint())).toBeTruthy();
			expect(screen.getByText(m.warpscout_badge_auto_scan())).toBeTruthy();
		});

		const blocked: [string, Partial<WarpScoutState>, () => string][] = [
			['no engine', { engine: { path: '/x', available: false } }, () => m.warpscout_err_engine_missing()],
			['no account', { account: null }, () => m.warpscout_scan_need_account_hint()],
			[
				'find-junk running',
				{ findJunk: { runId: 1, running: true, attempt: 1, maxAttempts: 8, thresholdPct: 95, attempts: [] } },
				() => m.warpscout_err_busy(),
			],
		];
		it.each(blocked)('blocks the start and shows the reason: %s', async (_name, over, reason) => {
			await mount(over);
			if (over.account === null) await fireEvent.click(searchToggle());
			expect(startBtn().disabled).toBe(true);
			expect(screen.getByText(reason())).toBeTruthy();
		});

		it('starts a search with the filters, the limit and the saved route', async () => {
			api.warpscoutScanStart.mockResolvedValue({ ok: true });
			await mount({
				config: {
					profileMode: 'single',
					profiles: [],
					awg: { signatureProfile: 'quic_initial', jc: 4, jmin: 40, jmax: 70 },
					scanInterface: 'nwg1',
				},
			});
			await fireEvent.input(screen.getByLabelText<HTMLInputElement>(m.freevpn_search_count()), {
				target: { value: '5' },
			});
			await openSettings();
			expect(document.querySelector('#scan-search-sec')).toBeNull();
			await fireEvent.click(screen.getByLabelText<HTMLInputElement>(m.warpscout_adaptive_label()));
			const budget = await waitFor(() => {
				const el = document.querySelector<HTMLInputElement>('#scan-search-sec');
				expect(el).not.toBeNull();
				return el!;
			});
			expect(budget.value).toBe('30');
			// Поля настроек поиска — ui/Input с подписью на рамке.
			expect(budget.closest('.control')?.querySelector('.field-label')?.textContent).toContain(m.warpscout_search_seconds());
			const rtt = screen.getByLabelText<HTMLInputElement>(m.warpscout_max_rtt());
			expect(rtt.closest('.control')?.querySelector('.field-label')).not.toBeNull();
			await fireEvent.input(budget, { target: { value: '45' } });

			await fireEvent.click(startBtn());
			await waitFor(() => expect(api.warpscoutScanStart).toHaveBeenCalledTimes(1));
			expect(api.warpscoutScanStart).toHaveBeenCalledWith({
				filters: expect.objectContaining({ protocol: 'awg', adaptive: true, searchSeconds: 45 }),
				maxHits: 5,
				maxCandidates: 0,
				ifname: 'nwg1',
			});

			// Адаптивный поиск — только для AmneziaWG.
			await fireEvent.click(screen.getByLabelText<HTMLInputElement>('WireGuard'));
			expect(document.querySelector('#scan-search-sec')).toBeNull();
		});

		it('clamps the limit to 1..100 while typing and restores the default on blur when empty', async () => {
			await mount();
			const input = screen.getByLabelText<HTMLInputElement>(m.freevpn_search_count());
			// Поле — ui/Input: подпись на рамке.
			expect(input.closest('.control')?.querySelector('.field-label')?.textContent).toContain(m.freevpn_search_count());
			expect(input.value).toBe('20');
			await fireEvent.input(input, { target: { value: '200' } });
			expect(input.value).toBe('100');
			await fireEvent.input(input, { target: { value: '1005' } });
			expect(input.value).toBe('100');
			await fireEvent.input(input, { target: { value: '0' } });
			expect(input.value).toBe('1');
			await fireEvent.input(input, { target: { value: '' } });
			expect(input.value).toBe('');
			await fireEvent.blur(input);
			expect(input.value).toBe('20');
		});

		it('keeps the protocol, the filters and the limit in the shared state across remounts', async () => {
			const st = await mount();
			await fireEvent.click(screen.getByLabelText<HTMLInputElement>('WireGuard'));
			await fireEvent.input(screen.getByLabelText<HTMLInputElement>(m.freevpn_search_count()), {
				target: { value: '7' },
			});
			await openSettings();
			await fireEvent.click(screen.getByLabelText<HTMLInputElement>(m.warpscout_require_tg()));
			expect(st.scanFilters.protocol).toBe('wg');
			expect(st.scanFilters.requireTelegram).toBe(true);

			cleanup();
			render(WarpSteps, { st });
			expect(screen.getByLabelText<HTMLInputElement>('WireGuard').checked).toBe(true);
			expect(screen.getByLabelText<HTMLInputElement>(m.freevpn_search_count()).value).toBe('7');
			await openSettings();
			expect(screen.getByLabelText<HTMLInputElement>(m.warpscout_require_tg()).checked).toBe(true);
		});

		it.each([
			['manual run', { running: true, owner: 'manual', total: 10, done: 2, hits: [] }, () => m.warpscout_badge_scanning(), 'state-off'],
			['autopilot run', { running: true, owner: 'autopilot', total: 10, done: 2, hits: [] }, () => m.warpscout_badge_auto_scan(), 'state-off'],
			['stopped', { running: false, aborted: true, total: 10, done: 4, hits: [] }, () => m.warpscout_badge_stopped(), 'state-warn'],
			['done', { running: false, total: 10, done: 10, hits: [] }, () => m.warpscout_badge_done(), 'state-ok'],
		] as [string, WarpScanStatus, () => string, string][])(
			'marks the phase with its own plate: %s',
			async (_name, scan, label, cls) => {
				await mount({ scan });
				const badge = screen.getByText(label()).closest<HTMLElement>('.badge');
				expect(badge?.classList.contains(cls)).toBe(true);
			},
		);

		it('shows the progress, the found count and the state badge', async () => {
			await mount({
				scan: { running: true, owner: 'manual', total: 200, done: 50, hits: [hit()], error: 'boom' },
			});
			const bar = screen.getByRole('progressbar');
			expect(bar.getAttribute('aria-valuenow')).toBe('25');
			expect(screen.getByText(m.freevpn_search_progress({ done: 50, total: 200, found: 1 }), { exact: false })).toBeTruthy();
			expect(screen.getByText(m.warpscout_badge_scanning())).toBeTruthy();
			expect(screen.getByText('boom')).toBeTruthy();
		});

		it('tells «nothing found» from «not searched yet», «stopped» and «failed»', async () => {
			const nothing = () => screen.queryByText(m.warpscout_empty_no_hits_title());
			await mount({ scan: { running: false, total: 40, done: 40, hits: [] } });
			expect(nothing()).toBeTruthy();
			expect(btn(m.freevpn_search_again()).disabled).toBe(false);
			stop?.();
			cleanup();

			await mount();
			expect(nothing()).toBeNull();
			expect(startBtn().disabled).toBe(false);
			stop?.();
			cleanup();

			await mount({ scan: { running: false, aborted: true, total: 40, done: 4, hits: [] } });
			expect(nothing()).toBeNull();
			stop?.();
			cleanup();

			await mount({ scan: { running: false, total: 40, done: 4, hits: [], error: 'нет маршрута до сети' } });
			expect(nothing()).toBeNull();
			const alert = screen.getByRole('alert');
			expect(alert.textContent).toContain(m.failure_action({ action: m.freevpn_search_failed(), reason: 'нет маршрута до сети' }));
			expect(alert.textContent).toContain(m.freevpn_search_failed_note());
		});
	});

	describe('steps', () => {
		it('without an account starts from the account and keeps the search closed', async () => {
			await mount({ account: null });
			expect(currentStep()).toBe(m.freevpn_acct_title());
			expect(btn(m.warpscout_register_btn()).disabled).toBe(false);
			expect(screen.queryByRole('button', { name: m.freevpn_search_start() })).toBeNull();
			expect(screen.getByText(m.freevpn_step_search_wait())).toBeTruthy();
			expect(screen.getByText(m.freevpn_step_tunnel_wait())).toBeTruthy();
		});

		it('with an account folds step 1 into its result and offers the search', async () => {
			await mount();
			expect(currentStep()).toBe(m.freevpn_search_title());
			expect(screen.getByText('WARP Free')).toBeTruthy();
			expect(screen.queryByText('172.16.0.2')).toBeNull();
			expect(startBtn().disabled).toBe(false);

			await fireEvent.click(btn(`${m.freevpn_step_details()}: ${m.freevpn_acct_title()}`));
			expect(screen.getByText('172.16.0.2')).toBeTruthy();
			await fireEvent.click(btn(`${m.freevpn_step_collapse()}: ${m.freevpn_acct_title()}`));
			expect(screen.queryByText('172.16.0.2')).toBeNull();
		});

		it('keeps the obfuscation and the scan settings under closed «Дополнительно»', async () => {
			await mount();
			expect(advanced().open).toBe(false);
			for (const el of [
				screen.getByText('Jc 4 · 40–70'),
				screen.getByText('quic_initial'),
				screen.getByText(m.freevpn_obf_row_awg31()),
				screen.getByLabelText(m.freevpn_route_label()),
				screen.getByLabelText('WireGuard'),
				screen.getByLabelText(m.freevpn_search_count()),
				screen.getByLabelText(m.warpscout_max_rtt()),
			]) {
				expect(advanced().contains(el)).toBe(true);
			}
			expect(advanced().contains(startBtn())).toBe(false);
		});

		it('with nodes found folds the search into its result and creates through the best node', async () => {
			await mount(
				withHits([
					hit({ endpoint: '162.159.192.2:500', pingMs: 70, colo: 'ARN', loc: 'SE' }),
					hit({ endpoint: '162.159.192.1:2408', pingMs: 25 }),
				]),
			);
			expect(currentStep()).toBe(m.freevpn_step_tunnel());
			expect(screen.queryByRole('progressbar')).toBeNull();
			expect(screen.getByText(/^Найдено: 2\. Лучший: .*Финляндия, 25 мс$/)).toBeTruthy();

			await fireEvent.click(btn(m.freevpn_step_create_best()));
			await screen.findByRole('dialog', { name: m.warpscout_modal_create_title() });
			expect(within(drawer()).getByText('162.159.192.1:2408')).toBeTruthy();
		});

		it('names the ready tunnel, hides the nodes and shows them again on demand', async () => {
			await mount(withHits([hit()]), [KERNEL_TARGET, { ...NATIVE_TARGET, running: false }]);
			expect(currentStep()).toBeUndefined();
			expect(screen.getByText(`WARP HEL, ${m.freevpn_step_tunnel_off({ name: 'WARP Native' })}`)).toBeTruthy();
			// Имя ссылки говорит, что открывается; видна только «Открыть».
			const link = screen.getByRole('link', { name: `${m.freevpn_step_open_tunnels()}: WARP HEL, WARP Native` });
			expect(link.getAttribute('href')).toBe('/tunnels');
			expect(link.textContent?.trim()).toBe(m.freevpn_step_open_tunnels());
			expect(screen.queryByRole('table')).toBeNull();
			await fireEvent.click(nodesToggle());
			expect(screen.getByRole('table')).toBeTruthy();
		});

		it('starts a new search from the folded row and then shows its nodes despite a ready tunnel', async () => {
			api.warpscoutScanStart.mockResolvedValue({ ok: true });
			const st = await mount(withHits([hit()]), [KERNEL_TARGET]);
			await fireEvent.click(btn(m.freevpn_search_again()));
			await waitFor(() => expect(api.warpscoutScanStart).toHaveBeenCalledTimes(1));
			await waitFor(() => expect(st.startingScan).toBe(false));

			warpScanPush.set({ running: true, owner: 'manual', total: 10, done: 2, hits: [] });
			await tick();
			expect(currentStep()).toBe(m.freevpn_search_title());
			expect(screen.getByRole('progressbar')).toBeTruthy();

			warpScanPush.set({ running: false, owner: 'manual', total: 10, done: 10, hits: [hit({ endpoint: '162.159.193.7:2408' })] });
			await tick();
			expect(currentStep()).toBe(m.freevpn_step_tunnel());
			expect(screen.queryByRole('progressbar')).toBeNull();
			expect(screen.getByRole('table').textContent).toContain('162.159.193.7:2408');
		});

		it.each([
			['failed', { total: 40, done: 4, error: 'нет маршрута до сети' }, () => 'нет маршрута до сети', () => m.freevpn_search_failed()],
			['was stopped', { total: 40, done: 4, aborted: true }, () => m.warpscout_badge_stopped(), () => m.freevpn_search_stopped()],
			['was stopped at once', { total: 0, done: 0, aborted: true }, () => m.warpscout_badge_stopped(), () => m.freevpn_search_stopped()],
			['found nothing', { total: 40, done: 40 }, () => m.warpscout_empty_no_hits_title(), () => m.warpscout_empty_no_hits_title()],
		] as [string, Partial<WarpScanStatus>, () => string, () => string][])(
			'shows that a repeated search %s though a tunnel is ready',
			async (_name, scan, detail, outcome) => {
				await mount({}, [KERNEL_TARGET]);
				warpScanPush.set({ running: true, owner: 'manual', total: 0, done: 0, hits: [] });
				await tick();
				warpScanPush.set({ running: false, owner: 'manual', total: 0, done: 0, hits: [], ...scan });
				await tick();
				expect(currentStep()).toBe(m.freevpn_search_title());
				expect(screen.getByText(detail(), { exact: false })).toBeTruthy();
				expect(btn(m.freevpn_search_again()).disabled).toBe(false);
				// Свернули — итог остаётся в строке.
				await fireEvent.click(collapse(m.freevpn_search_title()));
				expect(screen.getByText(outcome())).toBeTruthy();
			},
		);

		it('leaves the steps folded when the search failed before this visit and a tunnel is ready', async () => {
			await mount({ scan: { running: false, owner: 'manual', total: 40, done: 4, hits: [], error: 'нет маршрута' } }, [KERNEL_TARGET]);
			expect(currentStep()).toBeUndefined();
			expect(screen.queryByRole('alert')).toBeNull();
			// Итог поиска остаётся в строке.
			expect(screen.getByText(m.freevpn_search_failed())).toBeTruthy();
		});

		it('shows the error and the nodes when a repeated search failed halfway', async () => {
			await mount(withHits([hit()]), [KERNEL_TARGET]);
			warpScanPush.set({ running: true, owner: 'manual', total: 10, done: 2, hits: [] });
			await tick();
			warpScanPush.set({ running: false, owner: 'manual', total: 10, done: 4, hits: [hit()], error: 'сканер завершился' });
			await tick();
			expect(screen.getByRole('alert').textContent).toContain('сканер завершился');
			expect(screen.getByRole('table')).toBeTruthy();
			const step = screen.getByRole('heading', { name: m.freevpn_search_title() }).closest('section')!;
			expect(within(step).queryByRole('img', { name: m.freevpn_step_done() })).toBeNull();
		});

		it('folds a search stopped with nodes and says so in its row', async () => {
			await mount(withHits([hit()], { scan: { running: false, owner: 'manual', total: 40, done: 9, aborted: true, hits: [hit()] } }));
			expect(currentStep()).toBe(m.freevpn_step_tunnel());
			expect(screen.queryByRole('progressbar')).toBeNull();
			expect(screen.getByText(/^Поиск остановлен\. Найдено: 1\. Лучший: /)).toBeTruthy();
		});

		it('shows the progress in the folded row and does not offer a second search', async () => {
			await mount({ scan: { running: true, owner: 'manual', total: 200, done: 50, hits: [hit()] } });
			await fireEvent.click(collapse(m.freevpn_search_title()));
			expect(screen.getByText(m.freevpn_search_progress({ done: 50, total: 200, found: 1 }))).toBeTruthy();
			expect(screen.queryByRole('button', { name: m.freevpn_search_start() })).toBeNull();
			expect(screen.queryByRole('button', { name: m.freevpn_search_again() })).toBeNull();
		});

		it('shows the nodes found while another tab was open', async () => {
			const st = await mount({}, [KERNEL_TARGET]);
			warpScanPush.set({ running: true, owner: 'manual', total: 10, done: 2, hits: [] });
			await tick();
			cleanup();
			warpScanPush.set({ running: false, owner: 'manual', total: 10, done: 10, hits: [hit()] });
			render(WarpSteps, { st });
			expect(screen.getByRole('table').textContent).toContain('162.159.192.1:2408');
		});

		it('ties every «Подробнее» to the block it opens', async () => {
			await mount();
			const link = btn(`${m.freevpn_step_details()}: ${m.freevpn_acct_title()}`);
			const body = document.getElementById(link.getAttribute('aria-controls')!)!;
			expect(body.hidden).toBe(true);
			await fireEvent.click(link);
			expect(body.hidden).toBe(false);
			expect(body.textContent).toContain('172.16.0.2');
		});

		describe('when the pressed button disappears, the focus goes to the heading of the active step', () => {
			const press = async (b: HTMLElement) => {
				b.focus();
				await fireEvent.click(b);
			};
			const focused = (title: string) =>
				waitFor(() => {
					expect(document.activeElement?.tagName).toBe('H2');
					expect(document.activeElement?.textContent).toBe(title);
				});

			it('after «Искать заново»', async () => {
				api.warpscoutScanStart.mockResolvedValue({ ok: true });
				await mount(withHits([hit()]), [KERNEL_TARGET]);
				api.warpscoutState.mockResolvedValue(
					scoutState({ scan: { running: true, owner: 'manual', total: 10, done: 0, hits: [] } }),
				);
				await press(btn(m.freevpn_search_again()));
				await focused(m.freevpn_search_title());
			});

			it('after the registration', async () => {
				api.warpscoutRegister.mockResolvedValue(ACCOUNT);
				await mount({ account: null });
				api.warpscoutState.mockResolvedValue(scoutState());
				await press(btn(m.warpscout_register_btn()));
				await focused(m.freevpn_search_title());
			});

			it('after the tunnel is created', async () => {
				api.warpscoutApply.mockResolvedValue({ tunnel: KERNEL_TARGET, profileId: 'p1' });
				await mount(withHits([hit()]));
				await press(btn(m.freevpn_step_create_best()));
				await screen.findByRole('dialog');
				api.warpscoutTargets.mockResolvedValue([KERNEL_TARGET]);
				await press(within(drawer()).getByRole('button', { name: m.common_create() }));
				await focused(m.freevpn_step_tunnel());
			});
		});

		it('folds everything once the tunnel is created', async () => {
			api.warpscoutApply.mockResolvedValue({ tunnel: KERNEL_TARGET, profileId: 'p1' });
			await mount(withHits([hit()]));
			await fireEvent.click(btn(m.freevpn_step_create_best()));
			await screen.findByRole('dialog');
			api.warpscoutTargets.mockResolvedValue([KERNEL_TARGET]);
			await fireEvent.click(within(drawer()).getByRole('button', { name: m.common_create() }));
			await waitFor(() => expect(screen.getByText('WARP HEL')).toBeTruthy());
			expect(currentStep()).toBeUndefined();
			expect(screen.queryByRole('table')).toBeNull();
		});

		it('does not pass a failed tunnel list off as «no tunnel yet»', async () => {
			const st = createFreeVpnState();
			st.ws = scoutState();
			api.warpscoutState.mockResolvedValue(st.ws);
			api.warpscoutTargets.mockRejectedValue(new Error('boom'));
			stop = st.start();
			render(WarpSteps, { st });
			await waitFor(() => expect(screen.getByText(m.freevpn_step_tunnel_unknown())).toBeTruthy());
			expect(screen.queryByText(m.freevpn_step_tunnel_wait())).toBeNull();
		});
	});

	describe('route field', () => {
		const routes = [
			{ name: 'ppp0', label: 'Provider', kind: 'wan', up: true },
			{ name: 'nwg1', label: 'Office', kind: 'tunnel', up: false },
			{ name: 'nwg3', label: 'WARP HEL', kind: 'warp', up: true, tunnelMode: 'native' as const, tunnelId: 'awg50' },
		];

		it('lists WAN, tunnel and WARP routes and saves the choice at once', async () => {
			const st = await mount({ routes });
			// Сервер отдаёт сохранённое и в следующем снимке состояния.
			api.warpscoutSaveConfig.mockImplementation(async (cfg) => {
				api.warpscoutState.mockResolvedValue({ ...st.ws!, config: cfg });
				return cfg;
			});
			const field = screen.getByLabelText<HTMLButtonElement>(m.freevpn_route_label());
			expect(field.textContent).toContain('Provider');

			await fireEvent.click(field);
			expect(screen.getByText(m.warpscout_route_group_wan())).toBeTruthy();
			expect(screen.getByText(m.warpscout_route_group_tunnels())).toBeTruthy();
			expect(screen.getByText(m.warpscout_route_group_warp())).toBeTruthy();
			expect(screen.getByText(m.warpscout_route_stopped({ name: 'nwg1' }))).toBeTruthy();
			await fireEvent.click(screen.getByRole('option', { name: /WARP HEL/ }));

			await waitFor(() => expect(api.warpscoutSaveConfig).toHaveBeenCalledTimes(1));
			expect(api.warpscoutSaveConfig.mock.calls[0][0]).toMatchObject({ scanInterface: 'nwg3', profileMode: 'single' });
			await waitFor(() =>
				expect(get(notifications).some((n) => n.type === 'success' && n.message.includes('WARP HEL'))).toBe(true),
			);

			await fireEvent.click(screen.getByLabelText<HTMLButtonElement>(m.freevpn_route_label()));
			await fireEvent.click(screen.getAllByRole('option')[0]);
			await waitFor(() => expect(api.warpscoutSaveConfig).toHaveBeenCalledTimes(2));
			expect(api.warpscoutSaveConfig.mock.calls[1][0].scanInterface).toBeUndefined();
		});

		it('shows the saved route again when saving the choice fails', async () => {
			api.warpscoutSaveConfig.mockRejectedValue(new Error('nope'));
			await mount({ routes });
			await fireEvent.click(screen.getByLabelText<HTMLButtonElement>(m.freevpn_route_label()));
			await fireEvent.click(screen.getByRole('option', { name: /WARP HEL/ }));
			await waitFor(() => expect(get(notifications).some((n) => n.type === 'error')).toBe(true));
			await waitFor(() =>
				expect(screen.getByLabelText<HTMLButtonElement>(m.freevpn_route_label()).textContent).toContain('Provider'),
			);
			// На время сохранения список выключен: после отказа фокус снова на нём, а не в body.
			await waitFor(() =>
				expect(document.activeElement).toBe(screen.getByLabelText<HTMLButtonElement>(m.freevpn_route_label())),
			);
		});

		it('shows a saved route that is no longer listed', async () => {
			await mount({
				routes,
				config: {
					profileMode: 'single',
					profiles: [],
					awg: { signatureProfile: 'quic_initial', jc: 4, jmin: 40, jmax: 70 },
					scanInterface: 'gone0',
				},
			});
			expect(screen.getByLabelText<HTMLButtonElement>(m.freevpn_route_label()).textContent).toContain('gone0');
		});
	});

	describe('hits table', () => {
		it('puts the best hit first with a mark, location, ping and the Telegram column', async () => {
			await mount(
				withHits([
					hit({ endpoint: '162.159.192.2:500', pingMs: 70, colo: 'ARN', loc: 'SE', tgOk: false }),
					hit({ endpoint: '162.159.192.1:2408', pingMs: 25 }),
				]),
			);
			const rows = screen.getAllByRole('row').slice(1);
			expect(rows[0].textContent).toContain('162.159.192.1:2408');
			expect(within(rows[0]).getByText(m.freevpn_hit_best())).toBeTruthy();
			expect(within(rows[1]).queryByText(m.freevpn_hit_best())).toBeNull();
			expect(rows[1].textContent).toContain('ARN');
			expect(rows[1].textContent).toContain(m.warpscout_ms({ ms: 70 }));
			expect(screen.getByRole('columnheader', { name: 'Telegram' })).toBeTruthy();
			expect(within(rows[0]).getByRole('button', { name: m.freevpn_hit_create() })).toBeTruthy();
			expect(within(rows[0]).getByRole('button', { name: m.freevpn_hit_swap() })).toBeTruthy();
		});

		it('hides the Telegram column when it is neither required nor seen', async () => {
			await mount(withHits([hit({ tgOk: false })]));
			expect(screen.queryByRole('columnheader', { name: 'Telegram' })).toBeNull();
		});

		it('exports .conf and copies the endpoint from the row menu with keyboard and focus handling', async () => {
			const h = hit({ endpoint: '162.159.192.10:2408', pingMs: 24 });
			api.warpscoutExport.mockResolvedValue({ filename: 'warp-hel-awg.conf', content: '[Interface]\n' });
			const createUrl = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:mock');
			const revokeUrl = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {});
			const click = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});
			const select = vi.spyOn(HTMLTextAreaElement.prototype, 'select');
			try {
				await mount(withHits([h]));
				const more = btn(m.warpscout_row_more_aria());
				expect(more.getAttribute('aria-expanded')).toBe('false');
				await fireEvent.click(more);
				expect(more.getAttribute('aria-expanded')).toBe('true');
				const menu = await waitFor(() => {
					const el = document.querySelector<HTMLElement>('.row-overflow-menu');
					expect(el).not.toBeNull();
					return el!;
				});
				const items = [...menu.querySelectorAll<HTMLButtonElement>('button')];
				expect(items).toHaveLength(2);
				await waitFor(() => expect(document.activeElement).toBe(items[0]));
				await fireEvent.keyDown(menu, { key: 'ArrowDown' });
				expect(document.activeElement).toBe(items[1]);
				await fireEvent.keyDown(menu, { key: 'Escape' });
				await waitFor(() => expect(document.querySelector('.row-overflow-menu')).toBeNull());
				expect(document.activeElement).toBe(more);

				await fireEvent.click(more);
				await waitFor(() => expect(document.activeElement?.closest('.row-overflow-menu')).not.toBeNull());
				await fireEvent.keyDown(document.activeElement!, { key: 'Tab' });
				await waitFor(() => expect(document.querySelector('.row-overflow-menu')).toBeNull());
				expect(document.activeElement).toBe(more);

				await fireEvent.click(more);
				await fireEvent.click(await screen.findByRole('button', { name: m.warpscout_download_conf_menu() }));
				await waitFor(() =>
					expect(api.warpscoutExport).toHaveBeenCalledWith({
						endpoint: '162.159.192.10:2408',
						colo: 'HEL',
						protocol: 'awg',
					}),
				);
				expect(revokeUrl).toHaveBeenCalledWith('blob:mock');
				expect(document.activeElement).toBe(more);
				await waitFor(() =>
					expect(get(notifications).some((n) => n.type === 'success' && n.message.includes('warp-hel-awg.conf'))).toBe(true),
				);

				// Копирование по plain HTTP уводит фокус в скрытый textarea; после — возвращается.
				select.mockImplementation(function (this: HTMLTextAreaElement) {
					this.focus();
				});
				await fireEvent.click(more);
				await fireEvent.click(await screen.findByRole('button', { name: m.warpscout_copy_ep_menu() }));
				await waitFor(() => expect(document.querySelector('.row-overflow-menu')).toBeNull());
				expect(document.activeElement).toBe(more);

				// Прокрутка таблицы закрывает плавающее меню.
				await fireEvent.click(more);
				await waitFor(() => expect(document.querySelector('.row-overflow-menu')).not.toBeNull());
				await fireEvent.scroll(document.querySelector<HTMLElement>('.hits-table-wrap')!);
				await waitFor(() => expect(document.querySelector('.row-overflow-menu')).toBeNull());

				// Строка сдвинулась живым обновлением — меню закрывается, фокус на её «⋮».
				await fireEvent.click(more);
				await waitFor(() => expect(document.activeElement?.closest('.row-overflow-menu')).not.toBeNull());
				warpScanPush.set({
					running: true,
					owner: 'manual',
					total: 2,
					done: 2,
					hits: [hit({ endpoint: '162.159.193.5:2408', pingMs: 12, colo: 'ARN', loc: 'SE' }), h],
				});
				await waitFor(() => expect(document.querySelector('.row-overflow-menu')).toBeNull());
				expect(more.isConnected).toBe(true);
				expect(document.activeElement).toBe(more);
			} finally {
				createUrl.mockRestore();
				revokeUrl.mockRestore();
				click.mockRestore();
				select.mockRestore();
			}
		});

		it('ignores a second export while the first is still running', async () => {
			let resolve!: (v: { filename: string; content: string }) => void;
			api.warpscoutExport.mockReturnValue(new Promise((r) => (resolve = r)));
			const createUrl = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:mock');
			const revokeUrl = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {});
			const click = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});
			try {
				await mount(withHits([hit()]));
				const more = btn(m.warpscout_row_more_aria());
				for (let i = 0; i < 2; i++) {
					await fireEvent.click(more);
					await fireEvent.click(await screen.findByRole('button', { name: m.warpscout_download_conf_menu() }));
				}
				expect(api.warpscoutExport).toHaveBeenCalledTimes(1);
				resolve({ filename: 'w.conf', content: '' });
				await waitFor(() => expect(click).toHaveBeenCalledTimes(1));
			} finally {
				createUrl.mockRestore();
				revokeUrl.mockRestore();
				click.mockRestore();
			}
		});
	});

	describe('create drawer', () => {
		async function openCreate(over: Partial<WarpScoutState> = {}): Promise<FreeVpnState> {
			const st = await mount(withHits([hit({ endpoint: '162.159.193.9:2408', pingMs: 42 })], over));
			await fireEvent.click(btn(m.freevpn_hit_create()));
			await screen.findByRole('dialog', { name: m.warpscout_modal_create_title() });
			return st;
		}
		const submit = () => within(drawer()).getByRole<HTMLButtonElement>('button', { name: m.common_create() });

		it('asks for a name only, watches the connection by default and reports the license warning', async () => {
			api.warpscoutApply.mockResolvedValue({
				tunnel: { ...KERNEL_TARGET, id: 'awg9', name: 'WARP HEL', iface: 'awg9' },
				profileId: 'p1',
				licenseWarning: 'device_limit',
			});
			await openCreate();
			const d = within(drawer());
			const more = drawer().querySelector<HTMLDetailsElement>('details.kv-more')!;
			expect(more.open).toBe(false);
			expect(d.getByText('162.159.193.9:2408')).toBeTruthy();
			expect(more.contains(d.getByLabelText(m.warpscout_field_name()))).toBe(false);
			expect(more.contains(d.getByLabelText(m.freevpn_watch_label()))).toBe(false);
			for (const el of [
				d.getByLabelText(m.warpscout_acct_ipv4()),
				d.getByRole('radiogroup', { name: m.warpscout_field_tunnel_mode() }),
				d.getByRole('radiogroup', { name: m.warpscout_field_protocol() }),
				d.getByLabelText(m.warpscout_reuse_acct_create()),
			]) {
				expect(more.contains(el)).toBe(true);
			}
			expect(d.getByLabelText<HTMLInputElement>(m.freevpn_watch_label()).checked).toBe(true);
			expect(d.getByText(m.freevpn_watch_hint())).toBeTruthy();
			await fireEvent.click(submit());

			await waitFor(() => expect(api.warpscoutApply).toHaveBeenCalledTimes(1));
			expect(api.warpscoutApply).toHaveBeenCalledWith(
				expect.objectContaining({
					action: 'create',
					endpoint: '162.159.193.9:2408',
					colo: 'HEL',
					mode: 'kernel',
					protocol: 'awg',
					addressV4: '172.16.0.2',
					enableAutopilot: true,
					filters: expect.objectContaining({ protocol: 'awg' }),
				}),
			);
			await waitFor(() => {
				const list = get(notifications);
				expect(list.some((n) => n.type === 'success' && n.message.includes('WARP HEL'))).toBe(true);
				expect(list.some((n) => n.type === 'warning' && n.message.includes(m.warpscout_license_warn_device_limit()))).toBe(true);
			});
			await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		});

		it('blocks Create for Native WG with plain WireGuard', async () => {
			await openCreate();
			const d = within(drawer());
			await fireEvent.click(d.getByLabelText<HTMLInputElement>(m.backend_name_nativewg()));
			await fireEvent.click(d.getByLabelText<HTMLInputElement>('WG'));
			expect(submit().disabled).toBe(true);
			expect(d.getByText(m.warpscout_modal_native_wg_warn())).toBeTruthy();
			await fireEvent.click(d.getByLabelText<HTMLInputElement>('AmneziaWG'));
			expect(submit().disabled).toBe(false);
		});

		it('sends the search filters to the autopilot and says that the connection is watched', async () => {
			api.warpscoutApply.mockResolvedValue({ tunnel: KERNEL_TARGET, profileId: 'p1' });
			const st = await mount(withHits([hit()]));
			st.scanFilters.requireTelegram = true;
			await fireEvent.click(btn(m.freevpn_hit_create()));
			await screen.findByRole('dialog');
			await fireEvent.click(submit());
			await waitFor(() => expect(api.warpscoutApply).toHaveBeenCalledTimes(1));
			expect(api.warpscoutApply).toHaveBeenCalledWith(
				expect.objectContaining({
					enableAutopilot: true,
					filters: expect.objectContaining({ protocol: 'awg', requireTelegram: true }),
				}),
			);
			await waitFor(() =>
				expect(get(notifications).some((n) => n.message === m.warpscout_created_with_auto({ name: 'WARP HEL' }))).toBe(true),
			);
			expect(get(notifications).some((n) => n.type === 'warning')).toBe(false);
		});

		it('names the reason when the created tunnel did not start', async () => {
			const reason = 'адрес 172.16.0.2/32 пересекается с включённым интерфейсом «WARP FRA» (Wireguard2)';
			api.warpscoutApply.mockResolvedValue({ tunnel: { ...KERNEL_TARGET, startError: reason }, profileId: 'p1' });
			await openCreate();
			await fireEvent.click(submit());
			await waitFor(() =>
				expect(
					get(notifications).some(
						(n) => n.type === 'warning' && n.message === m.warpscout_created_not_started({ name: 'WARP HEL', reason }),
					),
				).toBe(true),
			);
			expect(get(notifications).some((n) => n.type === 'success')).toBe(false);
		});

		it('creates without watching when the switch is off and treats that as an edit', async () => {
			api.warpscoutApply.mockResolvedValue({ tunnel: KERNEL_TARGET });
			await openCreate();
			await fireEvent.click(within(drawer()).getByLabelText<HTMLInputElement>(m.freevpn_watch_label()));
			await fireEvent.click(within(drawer()).getByRole('button', { name: m.common_cancel() }));
			await fireEvent.click(await screen.findByRole('button', { name: m.routing_page_stay() }));
			await waitFor(() => expect(screen.getAllByRole('dialog')).toHaveLength(1));
			await fireEvent.click(submit());
			await waitFor(() => expect(api.warpscoutApply).toHaveBeenCalledTimes(1));
			expect(api.warpscoutApply.mock.calls[0][0]).toMatchObject({ enableAutopilot: false, filters: undefined });
			await waitFor(() => expect(get(notifications).some((n) => n.message === m.warpscout_created_ok({ name: 'WARP HEL' }))).toBe(true));
			expect(get(notifications).some((n) => n.type === 'warning')).toBe(false);
		});

		it('warns when the tunnel is created but the server did not start watching it', async () => {
			api.warpscoutApply.mockResolvedValue({ tunnel: KERNEL_TARGET });
			await openCreate();
			await fireEvent.click(submit());
			await waitFor(() =>
				expect(
					get(notifications).some((n) => n.type === 'warning' && n.message === m.freevpn_watch_not_enabled({ name: 'WARP HEL' })),
				).toBe(true),
			);
		});

		it('names the profile that stops being watched in the single mode', async () => {
			const other = {
				id: 'a',
				name: 'WARP Office',
				enabled: true,
				targetMode: 'kernel' as const,
				targetId: 'k9',
				filters: defaultFilters(0),
				checkIntervalSec: 60,
				failThreshold: 2,
				cooldownSec: 120,
			};
			const awg = { signatureProfile: 'quic_initial', jc: 4, jmin: 40, jmax: 70 };
			const warning = () => within(drawer()).queryByText(m.freevpn_watch_displaced({ name: 'WARP Office' }));
			await openCreate({ config: { profileMode: 'single', profiles: [other], awg } });
			expect(warning()).toBeTruthy();
			await fireEvent.click(within(drawer()).getByLabelText<HTMLInputElement>(m.freevpn_watch_label()));
			expect(warning()).toBeNull();
			stop?.();
			cleanup();

			await openCreate({ config: { profileMode: 'multi', profiles: [other], awg } });
			expect(warning()).toBeNull();
		});

		it('shows a failed create with its reason and keeps the window', async () => {
			api.warpscoutApply.mockRejectedValue(new Error('порт занят'));
			await openCreate();
			await fireEvent.click(submit());
			const message = m.failure_action({ action: m.freevpn_fail_create(), reason: 'порт занят' });
			await waitFor(() => expect(get(notifications).some((n) => n.type === 'error' && n.message === message)).toBe(true));
			expect(screen.queryByRole('dialog')).not.toBeNull();
		});

		it('does not pick the kernel mode when the router has no module and says why', async () => {
			const info = (kernel: boolean) =>
				({ backendAvailability: { nativewg: true, kernel }, kernelModuleExists: false }) as SystemInfo;
			systemInfo.applyMutationResponse(info(false));
			try {
				await openCreate();
				const d = within(drawer());
				expect(d.getByLabelText<HTMLInputElement>(m.backend_name_kernel()).disabled).toBe(true);
				expect(d.getByLabelText<HTMLInputElement>(m.backend_name_nativewg()).checked).toBe(true);
				expect(
					d.getByText(m.tunnel_edit_kind_unavailable({ name: m.backend_name_kernel(), reason: m.backend_kernel_no_module() })),
				).toBeTruthy();
			} finally {
				systemInfo.applyMutationResponse(info(true));
			}
		});

		it('follows the system info that came after the window opened, but not over a manual choice', async () => {
			const info = (nativewg: boolean, kernel: boolean) =>
				({ backendAvailability: { nativewg, kernel }, kernelModuleExists: false, nativewgReason: 'no-component' }) as SystemInfo;
			systemInfo.applyMutationResponse(info(true, true));
			try {
				await openCreate();
				const d = within(drawer());
				const kind = (name: string) => d.getByLabelText<HTMLInputElement>(name);
				expect(kind(m.backend_name_kernel()).checked).toBe(true);
				systemInfo.applyMutationResponse(info(true, false));
				await tick();
				expect(kind(m.backend_name_nativewg()).checked).toBe(true);
				expect(submit().disabled).toBe(false);

				systemInfo.applyMutationResponse(info(true, true));
				await tick();
				await fireEvent.click(kind(m.backend_name_nativewg()));
				systemInfo.applyMutationResponse(info(false, true));
				await tick();
				// Выбранный руками вид остался, но создать им нельзя — причина вне «Дополнительно».
				expect(kind(m.backend_name_nativewg()).checked).toBe(true);
				expect(submit().disabled).toBe(true);
				const why = d
					.getAllByText(m.tunnel_edit_kind_unavailable({ name: m.backend_name_nativewg(), reason: m.backend_no_wg_component() }))
					.filter((el) => !el.closest('details'));
				expect(why).toHaveLength(1);
			} finally {
				systemInfo.applyMutationResponse(info(true, true));
			}
		});

		const warpRoute = {
			name: 'nwg3',
			label: 'WARP HEL',
			kind: 'warp',
			up: true,
			tunnelMode: 'native' as const,
			tunnelId: 'awg50',
		};
		const viaWarp = (): Partial<WarpScoutState> => ({
			routes: [warpRoute],
			usedIpv4: ['172.16.0.2', '172.16.0.3'],
			config: {
				profileMode: 'single',
				profiles: [],
				awg: { signatureProfile: 'quic_initial', jc: 4, jmin: 40, jmax: 70 },
				scanInterface: 'nwg3',
			},
		});
		const addressField = () => within(drawer()).getByLabelText<HTMLInputElement>(m.warpscout_acct_ipv4());
		const viaField = () => within(drawer()).getByLabelText<HTMLButtonElement>(m.warpscout_modal_via_label());

		it('starts a cascade through the WARP search route: Native, free address, Kernel disabled', async () => {
			await openCreate(viaWarp());
			const d = within(drawer());
			expect(viaField().textContent).toContain('WARP HEL');
			expect(d.getByLabelText<HTMLInputElement>(m.backend_name_nativewg()).checked).toBe(true);
			expect(d.getByLabelText<HTMLInputElement>(m.backend_name_kernel()).disabled).toBe(true);
			// Первый свободный адрес: .2 и .3 заняты.
			expect(addressField().value).toBe('172.16.0.4');
			expect(d.getByLabelText<HTMLInputElement>(m.warpscout_field_name()).value).toBe('WARP-in-WARP HEL');

			// Напрямую: адрес и имя возвращаются к аккаунту, Kernel снова доступен.
			await fireEvent.click(viaField());
			await fireEvent.click(screen.getByRole('option', { name: m.warpscout_modal_via_direct() }));
			expect(addressField().value).toBe('172.16.0.2');
			expect(d.getByLabelText<HTMLInputElement>(m.warpscout_field_name()).value).toBe('WARP HEL');
			expect(d.getByLabelText<HTMLInputElement>(m.backend_name_kernel()).disabled).toBe(false);
		});

		it('blocks Create when the chosen WARP route disappears and when it comes back under Kernel AWG', async () => {
			const st = await openCreate(viaWarp());
			const d = within(drawer());
			expect(submit().disabled).toBe(false);

			st.ws!.routes = [];
			await tick();
			expect(d.getByText(m.warpscout_modal_via_lost())).toBeTruthy();
			expect(submit().disabled).toBe(true);

			// Без маршрута Kernel доступен; маршрут вернулся — Kernel с каскадом запрещён.
			await fireEvent.click(d.getByLabelText<HTMLInputElement>(m.backend_name_kernel()));
			st.ws!.routes = [warpRoute];
			await tick();
			expect(d.queryByText(m.warpscout_modal_via_lost())).toBeNull();
			expect(d.getByText(m.warpscout_modal_via_kernel_warn())).toBeTruthy();
			expect(submit().disabled).toBe(true);
		});

		it('describes the drawer and hides field explanations behind «?»', async () => {
			await openCreate(viaWarp());
			expectEditorDescription(m.warpscout_modal_create_title(), m.freevpn_drawer_desc_create());
			await expectFieldHelp(m.warpscout_modal_via_label(), m.warpscout_modal_via_hint({ name: 'WARP HEL' }));
			await expectFieldHelp(m.warpscout_reuse_acct_create(), m.warpscout_reuse_acct_hint());
			expect(drawer().querySelector('.toggle-spinner-slot')).toBeNull();
		});

		it('sends «the same account» when it is turned on', async () => {
			api.warpscoutApply.mockResolvedValue({ tunnel: KERNEL_TARGET, accountReused: true });
			await openCreate();
			expect(within(drawer()).queryByText(m.freevpn_reuse_acct_warn())).toBeNull();
			await fireEvent.click(within(drawer()).getByLabelText<HTMLInputElement>(m.warpscout_reuse_acct_create()));
			// Предупреждение о ключе видно сразу при включении, не за «?».
			expect(within(drawer()).getByText(m.freevpn_reuse_acct_warn())).toBeTruthy();
			await fireEvent.click(submit());
			await waitFor(() => expect(api.warpscoutApply).toHaveBeenCalledWith(expect.objectContaining({ reuseAccount: true })));
			await waitFor(() =>
				expect(get(notifications).some((n) => n.message === m.warpscout_created_reused_ok({ name: 'WARP HEL' }))).toBe(true),
			);
		});

		it('asks before discarding edits and closes without a question when untouched', async () => {
			await openCreate();
			await fireEvent.click(within(drawer()).getByRole('button', { name: m.common_cancel() }));
			await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());

			await fireEvent.click(btn(m.freevpn_hit_create()));
			await screen.findByRole('dialog');
			await fireEvent.input(within(drawer()).getByLabelText<HTMLInputElement>(m.warpscout_field_name()), {
				target: { value: 'My WARP' },
			});
			await fireEvent.click(within(drawer()).getByRole('button', { name: m.common_cancel() }));
			await fireEvent.click(await screen.findByRole('button', { name: m.editor_discard_confirm() }));
			await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
			expect(api.warpscoutApply).not.toHaveBeenCalled();
		});
	});

	describe('swap drawer', () => {
		const dtls: WarpAWGParams = { signatureProfile: 'dtls', jc: 5, jmin: 24, jmax: 105 };
		const swapSubmit = () => within(drawer()).getByRole<HTMLButtonElement>('button', { name: m.warpscout_swap_btn() });

		it('shows the saved obfuscation and blocks a WireGuard swap into Native WG', async () => {
			await mount(
				withHits([hit()], {
					config: { profileMode: 'single', profiles: [], awg: dtls },
				}),
				[NATIVE_TARGET],
			);
			await fireEvent.click(nodesToggle());
			await fireEvent.click(btn(m.freevpn_hit_swap()));
			await screen.findByRole('dialog', { name: m.warpscout_modal_swap_title() });
			expectEditorDescription(m.warpscout_modal_swap_title(), m.freevpn_drawer_desc_swap());
			// Лёгкое окно: одна колонка, обычная ширина.
			expect(drawer().querySelector('.editor-cols')).toBeNull();
			expect(drawer().querySelectorAll('.editor-col')).toHaveLength(1);
			expect(drawer().querySelector<HTMLElement>('.modal-card')!.style.maxWidth).toContain('560px');
			expect(drawer().querySelector('.toggle-spinner-slot')).toBeNull();
			expect(drawer().textContent).toContain('Jc 5');
			expect(drawer().textContent).toContain('24');
			expect(drawer().textContent).toContain('105');
			expect(swapSubmit().disabled).toBe(false);
			await fireEvent.click(within(drawer()).getByRole('button', { name: m.common_cancel() }));
			await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());

			await fireEvent.click(searchToggle());
			await fireEvent.click(screen.getByLabelText<HTMLInputElement>('WireGuard'));
			await fireEvent.click(btn(m.freevpn_hit_swap()));
			await screen.findByRole('dialog');
			expect(swapSubmit().disabled).toBe(true);
			expect(within(drawer()).getByText(m.warpscout_swap_native_wg_incompatible())).toBeTruthy();
		});

		it('warns that the tunnel keeps its name when auto-rename is off', async () => {
			await mount(
				withHits([hit()], {
					config: { profileMode: 'single', profiles: [], awg: dtls, autoRename: false },
				}),
				[KERNEL_TARGET],
			);
			await fireEvent.click(nodesToggle());
			await fireEvent.click(btn(m.freevpn_hit_swap()));
			await screen.findByRole('dialog');
			expect(within(drawer()).getByText(m.warpscout_swap_autorename_off({ name: 'WARP HEL' }))).toBeTruthy();
		});

		it('swaps with the autopilot turned on', async () => {
			api.warpscoutApply.mockResolvedValue({ tunnel: KERNEL_TARGET, profileId: 'p1' });
			await mount(withHits([hit()]), [KERNEL_TARGET]);
			await fireEvent.click(nodesToggle());
			await fireEvent.click(btn(m.freevpn_hit_swap()));
			await screen.findByRole('dialog');
			const toggle = within(drawer()).getByLabelText<HTMLInputElement>(m.freevpn_watch_label());
			expect(toggle.disabled).toBe(false);
			await fireEvent.click(toggle);
			await fireEvent.click(swapSubmit());
			await waitFor(() => expect(api.warpscoutApply).toHaveBeenCalledTimes(1));
			expect(api.warpscoutApply).toHaveBeenCalledWith(
				expect.objectContaining({
					action: 'swap',
					mode: 'kernel',
					targetId: 'k1',
					enableAutopilot: true,
					filters: expect.objectContaining({ protocol: 'awg' }),
				}),
			);
			await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		});

		describe('a tunnel that already has an autopilot profile', () => {
			const own = (over: Partial<WarpProfile> = {}): WarpProfile => ({
				id: 'own',
				name: 'Мой WARP',
				enabled: true,
				targetMode: 'kernel',
				targetId: 'k1',
				filters: { ...defaultFilters(0), allowedCountries: ['NL'] },
				checkIntervalSec: 300,
				failThreshold: 7,
				cooldownSec: 900,
				...over,
			});
			async function openSwap(profiles: WarpProfile[], targets: WarpTunnelRef[]): Promise<FreeVpnState> {
				const awg = { signatureProfile: 'quic_initial', jc: 4, jmin: 40, jmax: 70 };
				const st = await mount(
					withHits([hit()], { config: { profileMode: 'single', activeProfileId: profiles.find((p) => p.enabled)?.id, profiles, awg } }),
					targets,
				);
				await fireEvent.click(nodesToggle());
				await fireEvent.click(btn(m.freevpn_hit_swap()));
				await screen.findByRole('dialog');
				return st;
			}
			const toggle = () => within(drawer()).queryByLabelText<HTMLInputElement>(m.freevpn_watch_label());
			const already = () => within(drawer()).queryByText(m.freevpn_watch_already({ name: 'Мой WARP' }));

			it('says that it is watched and leaves the profile alone', async () => {
				api.warpscoutApply.mockResolvedValue({ tunnel: KERNEL_TARGET });
				await openSwap([own()], [KERNEL_TARGET]);
				expect(toggle()).toBeNull();
				expect(already()).toBeTruthy();
				await fireEvent.click(swapSubmit());
				await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
				expect(api.warpscoutApply).toHaveBeenCalledWith(
					expect.objectContaining({ targetId: 'k1', enableAutopilot: false, filters: undefined }),
				);
				expect(api.warpscoutSaveConfig).not.toHaveBeenCalled();
				expect(get(notifications).some((n) => n.type === 'warning')).toBe(false);
			});

			it('shows the watching of the chosen tunnel', async () => {
				await openSwap([own()], [KERNEL_TARGET, NATIVE_TARGET]);
				expect(already()).toBeTruthy();
				await fireEvent.click(within(drawer()).getByLabelText<HTMLButtonElement>(m.warpscout_field_tunnel()));
				await fireEvent.click(screen.getByRole('option', { name: /WARP Native/ }));
				expect(already()).toBeNull();
				expect(toggle()?.checked).toBe(false);
			});

			it('turns a stopped profile on with its own settings', async () => {
				api.warpscoutApply.mockResolvedValue({ tunnel: KERNEL_TARGET });
				api.warpscoutSaveConfig.mockImplementation(async (cfg) => cfg);
				await openSwap([own({ enabled: false })], [KERNEL_TARGET]);
				expect(toggle()?.checked).toBe(false);
				await fireEvent.click(toggle()!);
				await fireEvent.click(swapSubmit());
				await waitFor(() => expect(api.warpscoutSaveConfig).toHaveBeenCalledTimes(1));
				expect(api.warpscoutApply).toHaveBeenCalledWith(expect.objectContaining({ enableAutopilot: false }));
				const saved = api.warpscoutSaveConfig.mock.calls[0][0];
				expect(saved.activeProfileId).toBe('own');
				expect(saved.profiles).toEqual([
					expect.objectContaining({ id: 'own', enabled: true, checkIntervalSec: 300, failThreshold: 7, cooldownSec: 900 }),
				]);
				expect(saved.profiles[0].filters.allowedCountries).toEqual(['NL']);
			});

			const troubles = () => get(notifications).filter((n) => n.type === 'warning' || n.type === 'error');

			it('says why the watching did not start when the profile could not be saved', async () => {
				api.warpscoutApply.mockResolvedValue({ tunnel: KERNEL_TARGET });
				api.warpscoutSaveConfig.mockRejectedValue(new Error('нет места'));
				await openSwap([own({ enabled: false })], [KERNEL_TARGET]);
				await fireEvent.click(toggle()!);
				await fireEvent.click(swapSubmit());
				await waitFor(() => expect(troubles()).toHaveLength(1));
				expect(troubles()[0]).toMatchObject({
					type: 'warning',
					message: m.freevpn_watch_not_enabled({ name: 'WARP HEL' }),
					details: 'нет места',
				});
			});

			it('says that the watching did not start when the profile was deleted meanwhile', async () => {
				api.warpscoutApply.mockResolvedValue({ tunnel: KERNEL_TARGET });
				const st = await openSwap([own({ enabled: false })], [KERNEL_TARGET]);
				await fireEvent.click(toggle()!);
				api.warpscoutState.mockResolvedValue({ ...st.ws!, config: { ...st.ws!.config, profiles: [] } });
				await fireEvent.click(swapSubmit());
				await waitFor(() => expect(troubles()).toHaveLength(1));
				expect(troubles()[0]).toMatchObject({
					type: 'warning',
					message: m.freevpn_watch_not_enabled({ name: 'WARP HEL' }),
					details: m.freevpn_watch_profile_gone(),
				});
				expect(api.warpscoutSaveConfig).not.toHaveBeenCalled();
			});
		});

		it('says that the tunnel list did not load and loads it again', async () => {
			const st = await mount(withHits([hit()]));
			api.warpscoutTargets.mockRejectedValue(new Error('список недоступен'));
			await st.reloadTargets();
			await fireEvent.click(btn(m.freevpn_hit_swap()));
			await screen.findByRole('dialog');
			expect(within(drawer()).getByRole('alert').textContent).toContain('список недоступен');
			expect(within(drawer()).queryByText(m.warpscout_no_tunnels())).toBeNull();

			api.warpscoutTargets.mockResolvedValue([KERNEL_TARGET]);
			await fireEvent.click(within(drawer()).getByRole('button', { name: m.common_retry() }));
			await waitFor(() => expect(within(drawer()).getByLabelText(m.warpscout_field_tunnel())).toBeTruthy());
		});
	});

	it('forwards hit.awg found by the adaptive search into create, swap and export', async () => {
		const matchedAwg: WarpAWGParams = {
			signatureProfile: 'quic_initial',
			signatureHostPreset: 'ru_whitelist',
			generatedDomain: 'gosuslugi.ru',
			jc: 6,
			jmin: 22,
			jmax: 88,
			i1: '<b 0xc000000001>',
		};
		api.warpscoutApply.mockResolvedValue({ tunnel: KERNEL_TARGET });
		api.warpscoutExport.mockResolvedValue({ filename: 'w.conf', content: '' });
		const createUrl = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:mock');
		const revokeUrl = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {});
		const click = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});
		try {
			await mount(withHits([hit({ endpoint: '162.159.193.20:2408', awg: matchedAwg })]), [KERNEL_TARGET]);
			await fireEvent.click(nodesToggle());
			expect(screen.getByText(m.freevpn_hit_own_masking()).title).toContain('gosuslugi.ru');

			await fireEvent.click(btn(m.freevpn_hit_create()));
			await screen.findByRole('dialog');
			expect(drawer().textContent).toContain('gosuslugi.ru');
			expect(drawer().textContent).toContain('Jc 6');
			await fireEvent.click(within(drawer()).getByRole('button', { name: m.common_create() }));
			await waitFor(() => expect(api.warpscoutApply).toHaveBeenCalledTimes(1));
			expect(api.warpscoutApply).toHaveBeenLastCalledWith(
				expect.objectContaining({ action: 'create', endpoint: '162.159.193.20:2408', awg: matchedAwg }),
			);
			await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());

			// Туннель готов — шаг свернулся.
			await fireEvent.click(nodesToggle());
			await fireEvent.click(btn(m.freevpn_hit_swap()));
			await screen.findByRole('dialog');
			expect(drawer().textContent).toContain('22–88');
			expect(drawer().textContent).toContain('gosuslugi.ru');
			await fireEvent.click(within(drawer()).getByRole('button', { name: m.warpscout_swap_btn() }));
			await waitFor(() => expect(api.warpscoutApply).toHaveBeenCalledTimes(2));
			expect(api.warpscoutApply).toHaveBeenLastCalledWith(
				expect.objectContaining({ action: 'swap', endpoint: '162.159.193.20:2408', awg: matchedAwg }),
			);
			await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());

			await fireEvent.click(nodesToggle());
			const more = btn(m.warpscout_row_more_aria());
			await fireEvent.click(more);
			await fireEvent.click(await screen.findByRole('button', { name: m.warpscout_download_conf_menu() }));
			await waitFor(() =>
				expect(api.warpscoutExport).toHaveBeenCalledWith({
					endpoint: '162.159.193.20:2408',
					colo: 'HEL',
					protocol: 'awg',
					awg: matchedAwg,
				}),
			);

			// Меню открыто, а адаптивный поиск улучшил ту же строку — экспорт берёт свежий hit.awg.
			const faster: WarpAWGParams = { ...matchedAwg, generatedDomain: 'cloudflare.com', jc: 5 };
			await waitFor(() => expect(document.activeElement).toBe(more));
			await fireEvent.click(more);
			await waitFor(() => expect(document.querySelector('.row-overflow-menu')).not.toBeNull());
			warpScanPush.set({
				running: true,
				owner: 'manual',
				total: 4,
				done: 3,
				hits: [hit({ endpoint: '162.159.193.20:2408', pingMs: 19, awg: faster })],
			});
			await tick();
			await fireEvent.click(screen.getByRole('button', { name: m.warpscout_download_conf_menu() }));
			await waitFor(() =>
				expect(api.warpscoutExport).toHaveBeenLastCalledWith(expect.objectContaining({ awg: faster })),
			);
		} finally {
			createUrl.mockRestore();
			revokeUrl.mockRestore();
			click.mockRestore();
		}
	});
});
