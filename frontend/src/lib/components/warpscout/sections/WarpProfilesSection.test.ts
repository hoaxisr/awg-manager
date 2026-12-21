import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { get } from 'svelte/store';
import { notifications } from '$lib/stores/notifications';
import { warpWatchPush } from '$lib/stores/warpscout';
import { m } from '$lib/i18n';
import type {
	WarpConfig,
	WarpProfile,
	WarpProfileStats,
	WarpScoutState,
	WarpTunnelRef,
} from '$lib/types/warpscout';
import { defaultFilters, formatTime, humanizeSwapReason } from '../warpscoutUi';
import sectionSource from './WarpProfilesSection.svelte?raw';
import shellSource from '$lib/components/ui/EditorShell.svelte?raw';
import { phoneBlock, phoneGrid, ruleFor } from '$lib/test-utils/cssRules';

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
	warpscoutResetStats: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));

import { createFreeVpnState, type FreeVpnState } from '../freeVpnState.svelte';
import WarpProfilesSection from './WarpProfilesSection.svelte';
import { expectEditorDescription, expectFieldHelp } from '../fieldHelp.test-helper';

function profile(id: string, over: Partial<WarpProfile> = {}): WarpProfile {
	return {
		id,
		name: `WARP ${id.toUpperCase()}`,
		enabled: false,
		targetMode: 'kernel',
		targetId: `t-${id}`,
		filters: defaultFilters(0),
		checkIntervalSec: 60,
		failThreshold: 2,
		cooldownSec: 120,
		...over,
	};
}

function target(id: string): WarpTunnelRef {
	return {
		mode: 'kernel',
		id: `t-${id}`,
		name: `Tunnel ${id}`,
		iface: `nwg-${id}`,
		endpoint: '162.159.192.1:2408',
		isWarp: true,
		running: true,
		protected: false,
	};
}

function stats(id: string, ok: number, total: number): WarpProfileStats {
	return { profileId: id, checksTotal: total, checksOk: ok, checksFail: total - ok, swapsOk: 0, swapsFail: 0 };
}

function scoutState(config: Partial<WarpConfig> = {}, over: Partial<WarpScoutState> = {}): WarpScoutState {
	return {
		engine: { path: '/opt/sbin/awgm-warpscout', available: true },
		account: null,
		accountUnreadable: false,
		defaultWan: 'ppp0',
		routes: [],
		config: {
			profileMode: 'single',
			autoRename: true,
			profiles: [profile('a', { enabled: true }), profile('b')],
			activeProfileId: 'a',
			awg: { signatureProfile: 'quic_initial', jc: 4, jmin: 40, jmax: 70 },
			...config,
		},
		scan: { running: false, total: 0, done: 0, hits: [] },
		watch: [{ profileId: 'a', state: 'ok', fails: 0 }],
		stats: [stats('a', 9, 10)],
		history: [],
		...over,
	};
}

let stop: (() => void) | null = null;
// Состояние «на сервере»: сохранение его меняет, перечитывание его отдаёт.
let server: WarpScoutState;

async function mount(s: WarpScoutState = scoutState()): Promise<FreeVpnState> {
	const st = createFreeVpnState();
	st.ws = s;
	server = s;
	api.warpscoutTargets.mockResolvedValue([target('a'), target('b')]);
	stop = st.start();
	render(WarpProfilesSection, { st });
	await waitFor(() => expect(st.targets).toHaveLength(2));
	return st;
}

const toggle = (name: string) =>
	screen.getByRole<HTMLInputElement>('checkbox', { name: `${m.warpscout_toggle_active()}: ${name}` });

const sent = (i = 0) => api.warpscoutSaveConfig.mock.calls[i][0] as WarpConfig;
const dialog = () => screen.getByRole('dialog');
const saveBtn = () => within(dialog()).getByRole<HTMLButtonElement>('button', { name: m.common_save() });
const intervalInput = () => within(dialog()).getByLabelText<HTMLInputElement>(m.warpscout_interval_sec());

describe('WarpProfilesSection', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		notifications.clearAll();
		warpWatchPush.set(null);
		api.warpscoutState.mockImplementation(async () => server);
		api.warpscoutSaveConfig.mockImplementation(async (cfg: WarpConfig) => {
			server = { ...server, config: cfg };
			return cfg;
		});
	});
	afterEach(() => {
		stop?.();
		stop = null;
		cleanup();
	});

	it('lists the saved profiles with tunnel, checks and state', async () => {
		await mount();
		expect(screen.getByRole('heading', { name: m.freevpn_profiles_title() })).toBeTruthy();
		const rows = screen.getAllByRole('row').slice(1);
		expect(rows).toHaveLength(2);
		expect(within(rows[0]).getByText('Tunnel a')).toBeTruthy();
		expect(within(rows[0]).getByText(m.freevpn_checks_ratio({ pct: '90%', ok: 9, total: 10 }))).toBeTruthy();
		expect(within(rows[0]).getByText(m.warpscout_state_ok())).toBeTruthy();
		expect(within(rows[1]).getByText(m.warpscout_badge_off())).toBeTruthy();
		expect(within(rows[1]).getByText(m.warpscout_state_no_data())).toBeTruthy();
	});

	it('shows a plate when there are no profiles', async () => {
		await mount(scoutState({ profiles: [], activeProfileId: undefined }));
		expect(screen.getByText(m.warpscout_empty_profiles())).toBeTruthy();
		expect(screen.queryByRole('table')).toBeNull();
	});

	it('in single mode enabling a profile turns the others off in one save', async () => {
		await mount();
		await fireEvent.click(toggle('WARP B'));
		await waitFor(() => expect(api.warpscoutSaveConfig).toHaveBeenCalledTimes(1));
		expect(sent().profiles.map((p) => [p.id, p.enabled])).toEqual([
			['a', false],
			['b', true],
		]);
		expect(sent().activeProfileId).toBe('b');
		await waitFor(() => expect(toggle('WARP B').checked).toBe(true));
		expect(toggle('WARP A').checked).toBe(false);
	});

	it('saves the mode right away', async () => {
		await mount();
		await fireEvent.click(screen.getByLabelText<HTMLInputElement>(m.freevpn_mode_multi()));
		await waitFor(() => expect(api.warpscoutSaveConfig).toHaveBeenCalledTimes(1));
		expect(sent().profileMode).toBe('multi');
		expect(sent().profiles).toHaveLength(2);
	});

	it('puts the radio back when saving the mode fails', async () => {
		api.warpscoutSaveConfig.mockRejectedValue(new Error('denied'));
		await mount();
		const multi = screen.getByLabelText<HTMLInputElement>(m.freevpn_mode_multi());
		await fireEvent.click(multi);
		await waitFor(() => expect(api.warpscoutSaveConfig).toHaveBeenCalledTimes(1));
		await waitFor(() => expect(multi.checked).toBe(false));
		expect(screen.getByLabelText<HTMLInputElement>(m.freevpn_mode_single()).checked).toBe(true);
	});

	it('disables autoRename via the checkbox and saves it right away', async () => {
		await mount();
		const box = screen.getByLabelText<HTMLInputElement>(m.warpscout_autorename_toggle());
		expect(box.checked).toBe(true);
		await fireEvent.click(box);
		await waitFor(() => expect(api.warpscoutSaveConfig).toHaveBeenCalledTimes(1));
		expect(sent().autoRename).toBe(false);
	});

	it('deletes a profile only after confirmation and saves without it', async () => {
		await mount();
		const row = screen.getAllByRole('row')[2];
		await fireEvent.click(within(row).getByRole('button', { name: m.warpscout_row_more_aria() }));
		await fireEvent.click(screen.getByRole('menuitem', { name: m.common_delete() }));
		expect(api.warpscoutSaveConfig).not.toHaveBeenCalled();

		await fireEvent.click(screen.getByRole('button', { name: m.common_delete() }));
		await waitFor(() => expect(api.warpscoutSaveConfig).toHaveBeenCalledTimes(1));
		expect(sent().profiles.map((p) => p.id)).toEqual(['a']);
	});

	it('keeps the edited field on a watchdog event and updates the live stats', async () => {
		const st = await mount();
		await fireEvent.click(screen.getByRole('button', { name: 'WARP A' }));
		expect(within(dialog()).getByText('90%')).toBeTruthy();
		await fireEvent.input(intervalInput(), { target: { value: '90' } });

		server = scoutState({}, { stats: [stats('a', 20, 20)] });
		warpWatchPush.set({ profileId: 'a', state: 'ok', fails: 0 });
		await waitFor(() => expect(within(dialog()).getByText('100%')).toBeTruthy(), { timeout: 2000 });
		expect(st.ws?.stats?.[0].checksOk).toBe(20);
		expect(intervalInput().value).toBe('90');
	});

	it('hides the auto-rename explanation behind «?»', async () => {
		await mount();
		expect(screen.getByLabelText<HTMLInputElement>(m.warpscout_autorename_toggle()).closest('[title]')).toBeNull();
		// «?» стоит сразу за текстом подписи, а не у правого края строки.
		const caption = [...document.querySelectorAll('label')].find((l) => l.textContent?.trim() === m.warpscout_autorename_toggle());
		expect(caption?.nextElementSibling?.classList.contains('param-help')).toBe(true);
		// Подпись — только текст (переключатель отдельно), иначе блок подписи тянется на всю строку.
		expect(caption?.querySelector('input')).toBeNull();
		expect(caption?.parentElement?.tagName).toBe('SPAN');
		await expectFieldHelp(m.warpscout_autorename_toggle(), m.warpscout_autorename_tip());
	});

	it('describes the editor, explains fields behind «?» and picks the protocol with radios', async () => {
		await mount();
		await fireEvent.click(screen.getByRole('button', { name: 'WARP B' }));
		expectEditorDescription(m.freevpn_profile_title(), m.freevpn_drawer_desc_profile());
		await expectFieldHelp(m.warpscout_cooldown_sec(), m.warpscout_cooldown_tip());
		await expectFieldHelp(m.warpscout_max_rtt(), m.warpscout_max_rtt_hint());
		expect(within(dialog()).queryByText('0 = ∞')).toBeNull();

		const proto = within(dialog()).getByRole('radiogroup', { name: m.warpscout_proto_label() });
		expect(within(proto).getByLabelText<HTMLInputElement>(m.warpscout_proto_awg_full()).checked).toBe(true);
		await fireEvent.click(within(proto).getByLabelText<HTMLInputElement>('WireGuard'));
		await fireEvent.click(saveBtn());
		await waitFor(() => expect(api.warpscoutSaveConfig).toHaveBeenCalledTimes(1));
		expect(sent().profiles[1].filters.protocol).toBe('wg');
	});

	it('lays the editor out in two columns: settings left, state and stats as rows right', async () => {
		await mount();
		await fireEvent.click(screen.getByRole('button', { name: 'WARP A' }));
		const cols = [...dialog().querySelectorAll<HTMLElement>('.editor-cols > .editor-col')];
		expect(cols).toHaveLength(2);
		const groups = (col: HTMLElement) => [...col.querySelectorAll('h4')].map((h) => h.textContent?.trim());
		expect(groups(cols[0])).toEqual([m.freevpn_profile_group_check(), m.freevpn_profile_group_pick()]);
		expect(groups(cols[1])).toEqual([m.freevpn_col_state(), m.freevpn_profile_group_stats()]);
		expect(within(cols[0]).getByLabelText<HTMLInputElement>(m.warpscout_profile_name()).value).toBe('WARP A');
		expect(within(cols[0]).getByLabelText<HTMLInputElement>(m.warpscout_interval_sec())).toBeTruthy();

		// Показатели — строки «подпись — значение», плиток нет.
		const rows = [...cols[1].querySelectorAll('.kv-row')].map((r) => r.querySelector('.kv-label')?.textContent?.trim());
		expect(rows).toEqual([m.freevpn_stat_success(), m.freevpn_stat_ping(), m.freevpn_stat_swaps(), m.freevpn_stat_on_node()]);
		expect(cols[1].querySelector('.kv-row')?.textContent).toContain('90%');
		expect(dialog().querySelector('.kpi-tile')).toBeNull();
		expect(within(cols[1]).getByRole('button', { name: m.freevpn_profile_reset_stats() })).toBeTruthy();
		// На телефоне колонки встают друг под другом (окно там на весь экран — Modal variant="editor").
		expect(ruleFor(phoneBlock(shellSource), '.editor-cols', dialog().querySelector('.editor-cols'))).toMatch(
			/grid-template-columns:\s*minmax\(0, 1fr\)/,
		);
	});

	it('hides the rare pick filters under «Show additional settings»', async () => {
		await mount();
		await fireEvent.click(screen.getByRole('button', { name: 'WARP B' }));
		const d = within(dialog());
		expect(d.queryByLabelText(m.warpscout_require_tg())).toBeNull();
		expect(d.queryByRole('group', { name: m.warpscout_exclude_colos_aria() })).toBeNull();
		await fireEvent.click(d.getByRole('button', { name: m.freevpn_editor_more() }));
		expect(d.getByLabelText<HTMLInputElement>(m.warpscout_require_tg())).toBeTruthy();
		expect(d.getByRole('group', { name: m.warpscout_exclude_colos_aria() })).toBeTruthy();
		expect(d.getByRole('button', { name: m.freevpn_editor_less() }).getAttribute('aria-expanded')).toBe('true');
	});

	it('saves the edited profile replacing only it and closes the editor', async () => {
		await mount();
		await fireEvent.click(screen.getByRole('button', { name: 'WARP B' }));
		await fireEvent.input(intervalInput(), { target: { value: '90' } });
		await fireEvent.click(saveBtn());
		await waitFor(() => expect(api.warpscoutSaveConfig).toHaveBeenCalledTimes(1));
		expect(sent().profiles.map((p) => [p.id, p.checkIntervalSec, p.enabled])).toEqual([
			['a', 60, true],
			['b', 90, false],
		]);
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});

	it('refuses to save a new profile without a tunnel', async () => {
		await mount();
		await fireEvent.click(screen.getByRole('button', { name: m.freevpn_add_profile() }));
		await fireEvent.click(saveBtn());
		expect(within(dialog()).getByRole('alert').textContent).toContain(m.freevpn_profile_pick_tunnel());
		expect(api.warpscoutSaveConfig).not.toHaveBeenCalled();
	});

	it('asks before dropping edits on Cancel', async () => {
		await mount();
		await fireEvent.click(screen.getByRole('button', { name: 'WARP A' }));
		await fireEvent.input(intervalInput(), { target: { value: '90' } });
		await fireEvent.click(within(dialog()).getByRole('button', { name: m.common_cancel() }));
		expect(screen.getByText(m.editor_discard_title())).toBeTruthy();
		expect(api.warpscoutSaveConfig).not.toHaveBeenCalled();
	});

	it('resets profile stats after confirmation', async () => {
		api.warpscoutResetStats.mockResolvedValue({ ok: true });
		await mount();
		await fireEvent.click(screen.getByRole('button', { name: 'WARP A' }));
		await fireEvent.click(within(dialog()).getByRole('button', { name: m.freevpn_profile_reset_stats() }));
		expect(api.warpscoutResetStats).not.toHaveBeenCalled();
		const confirm = screen.getAllByRole('button', { name: m.warpscout_reset_btn() }).at(-1)!;
		await fireEvent.click(confirm);
		await waitFor(() => expect(api.warpscoutResetStats).toHaveBeenCalledWith('a'));
		expect(get(notifications).some((n) => n.message === m.warpscout_stats_reset_ok())).toBe(true);
	});

	it('names the toggle column «Активен» in single mode and «Включён» in multi mode', async () => {
		await mount();
		expect(screen.getByRole('columnheader', { name: m.warpscout_toggle_active() })).toBeTruthy();
		await fireEvent.click(screen.getByLabelText<HTMLInputElement>(m.freevpn_mode_multi()));
		await waitFor(() =>
			expect(screen.getByRole('columnheader', { name: m.warpscout_toggle_enabled() })).toBeTruthy(),
		);
		expect(
			screen.getByRole('checkbox', { name: `${m.warpscout_toggle_enabled()}: WARP A` }),
		).toBeTruthy();
	});

	it('puts the autoRename checkbox back when saving fails', async () => {
		api.warpscoutSaveConfig.mockRejectedValue(new Error('denied'));
		await mount();
		const box = screen.getByLabelText<HTMLInputElement>(m.warpscout_autorename_toggle());
		await fireEvent.click(box);
		await waitFor(() => expect(api.warpscoutSaveConfig).toHaveBeenCalledTimes(1));
		await waitFor(() => expect(box.checked).toBe(true));
	});

	it('keeps the profile when the delete confirmation is cancelled', async () => {
		await mount();
		const row = screen.getAllByRole('row')[2];
		await fireEvent.click(within(row).getByRole('button', { name: m.warpscout_row_more_aria() }));
		await fireEvent.click(screen.getByRole('menuitem', { name: m.common_delete() }));
		await fireEvent.click(screen.getByRole('button', { name: m.common_cancel() }));
		await waitFor(() => expect(screen.queryByText(m.warpscout_confirm_del_profile_title())).toBeNull());
		expect(api.warpscoutSaveConfig).not.toHaveBeenCalled();
		expect(screen.getAllByRole('row')).toHaveLength(3);
	});

	it('shows the watchdog message under the state badge', async () => {
		await mount(scoutState({}, { watch: [{ profileId: 'a', state: 'degraded', fails: 1, message: 'trace timeout' }] }));
		const row = screen.getAllByRole('row')[1];
		expect(within(row).getByText(m.warpscout_state_degraded())).toBeTruthy();
		expect(within(row).getByText(humanizeSwapReason('trace timeout'))).toBeTruthy();
	});

	it('shows the live state of the saved profile in the editor', async () => {
		const pause = new Date(Date.now() + 3_600_000).toISOString();
		const checked = new Date(Date.now() - 60_000).toISOString();
		await mount(
			scoutState(
				{},
				{
					watch: [
						{
							profileId: 'a',
							state: 'degraded',
							fails: 3,
							message: 'trace timeout',
							endpoint: '162.159.192.9:2408',
							nextSwapAfter: pause,
							lastCheck: checked,
							trace: { colo: 'HEL', loc: 'FI', warp: 'on', ip: '1.1.1.1', latencyMs: 42 },
						},
					],
				},
			),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'WARP A' }));
		const d = within(dialog());
		expect(d.getByText(m.warpscout_state_degraded())).toBeTruthy();
		expect(d.getByText(humanizeSwapReason('trace timeout'))).toBeTruthy();
		expect(d.getByText('162.159.192.9:2408')).toBeTruthy();
		const text = dialog().textContent ?? '';
		expect(text).toContain('HEL');
		expect(text).toContain('warp=on');
		expect(text).toContain(m.warpscout_sum_fails({ n: 3 }));
		expect(text).toContain(m.warpscout_sum_cooldown_until({ time: formatTime(pause) }));
		expect(text).toContain(m.warpscout_sum_checked_at({ time: formatTime(checked) }));
	});

	it('does not show a past cooldown in the editor', async () => {
		const past = new Date(Date.now() - 60_000).toISOString();
		await mount(scoutState({}, { watch: [{ profileId: 'a', state: 'ok', fails: 0, nextSwapAfter: past }] }));
		await fireEvent.click(screen.getByRole('button', { name: 'WARP A' }));
		expect(dialog().textContent).not.toContain(m.warpscout_sum_cooldown_until({ time: formatTime(past) }));
	});

	it('refuses to save a profile deleted while the editor was open', async () => {
		const st = await mount();
		await fireEvent.click(screen.getByRole('button', { name: 'WARP B' }));
		await fireEvent.input(intervalInput(), { target: { value: '90' } });
		server = scoutState({ profiles: [profile('a', { enabled: true })] });
		await st.reload();
		await fireEvent.click(saveBtn());
		expect(get(notifications).some((n) => n.type === 'error' && n.message === m.freevpn_profile_gone())).toBe(true);
		expect(api.warpscoutSaveConfig).not.toHaveBeenCalled();
		expect(screen.queryByRole('dialog')).not.toBeNull();
	});

	it('takes enabled from the saved profile, not from the editor copy', async () => {
		const st = await mount(scoutState({ profileMode: 'multi' }));
		await fireEvent.click(screen.getByRole('button', { name: 'WARP B' }));
		await fireEvent.input(intervalInput(), { target: { value: '90' } });
		server = scoutState({ profileMode: 'multi', profiles: [profile('a', { enabled: true }), profile('b', { enabled: true })] });
		await st.reload();
		await fireEvent.click(saveBtn());
		await waitFor(() => expect(api.warpscoutSaveConfig).toHaveBeenCalledTimes(1));
		const b = sent().profiles.find((p) => p.id === 'b')!;
		expect(b.enabled).toBe(true);
		expect(b.checkIntervalSec).toBe(90);
	});

	it('on a phone gives the endpoint its own unbroken line and lets the watch message wrap', async () => {
		await mount(
			scoutState(
				{},
				{
					watch: [
						{
							profileId: 'a',
							state: 'degraded',
							fails: 1,
							message: 'trace timeout',
							endpoint: '162.159.192.9:2408',
							trace: { colo: 'HEL', loc: 'FI', warp: 'on', ip: '1.1.1.1', latencyMs: 42 },
						},
					],
				},
			),
		);
		const block = phoneBlock(sectionSource);
		const row = screen.getByRole('button', { name: 'WARP A' }).closest('tr')!;
		const rule = (selector: string) => ruleFor(block, selector, row.querySelector(selector));
		// Строка: имя и состояние, туннель, адрес узла — каждый на своей строке сетки.
		const grid = ruleFor(block, 'tbody tr', row);
		expect(/grid-template-columns:([^;]*);/.exec(grid)?.[1].trim()).toBe('auto minmax(0, 1fr) minmax(0, 1fr) auto');
		const phone = phoneGrid(sectionSource, row);
		expect(phone.areas).toMatch(/'toggle name state menu'\s*'toggle tunnel tunnel menu'\s*'toggle node node menu'/);
		expect(phone.cells.get('node')).toBe(row.querySelector('.col-node'));
		expect(phone.cells.get('state')).toBe(row.querySelector('.col-state'));
		// Адрес узла не переносится внутри: своя строка во всю ширину, обрезка многоточием.
		const node = rule('.col-node');
		expect(node).toContain('grid-area: node');
		expect(node).toContain('white-space: nowrap');
		expect(node).toContain('text-overflow: ellipsis');
		expect(node).not.toContain('overflow-wrap');
		// Сообщение сторожа переносится по словам и не распирает колонку.
		const state = rule('.col-state');
		expect(row.querySelector('.col-state .state-msg')).not.toBeNull();
		expect(state).toContain('grid-area: state');
		expect(state).toContain('min-width: 0');
		expect(state).toContain('overflow-wrap: break-word');
		// Подстрока «HEL · на узле …» на телефоне скрыта, сам адрес — нет.
		expect(ruleFor(block, '.col-ping,\n\t\t.col-checks,\n\t\t.sub.node-sub', row.querySelector('.node-sub'))).toMatch(/display:\s*none/);
		expect(phone.hidden.some((el) => el.matches('.col-node, .col-state, .state-msg'))).toBe(false);
	});
});
