import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { get } from 'svelte/store';
import { tick } from 'svelte';
import { notifications } from '$lib/stores/notifications';
import { warpFindJunkPush } from '$lib/stores/warpscout';
import { m } from '$lib/i18n';
import type {
	WarpAccount,
	WarpAWGParams,
	WarpFindJunkStatus,
	WarpJunkAttempt,
	WarpScoutState,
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
	warpscoutFindJunkStart: vi.fn(),
	warpscoutFindJunkStop: vi.fn(),
	warpscoutFindJunkApply: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));

const nav = await vi.hoisted(async () => {
	const { writable } = await import('svelte/store');
	return { page: writable({ url: new URL('http://router/free-vpn') }), goto: vi.fn() };
});
vi.mock('$app/stores', () => ({ page: nav.page }));
vi.mock('$app/navigation', () => ({ goto: nav.goto }));

import { createFreeVpnState, type FreeVpnState } from '../freeVpnState.svelte';
import WarpObfuscationSection from './WarpObfuscationSection.svelte';
import { expectEditorDescription, expectFieldHelp } from '../fieldHelp.test-helper';

const BASE_AWG: WarpAWGParams = {
	signatureProfile: 'sip',
	jc: 6,
	jmin: 42,
	jmax: 128,
	generatedDomain: 'habr.com',
};

function scoutState(awg: WarpAWGParams = BASE_AWG, over: Partial<WarpScoutState> = {}): WarpScoutState {
	return {
		engine: { path: '/opt/sbin/awgm-warpscout', available: true },
		account: null,
		accountUnreadable: false,
		defaultWan: 'ppp0',
		routes: [],
		config: { profileMode: 'single', profiles: [], awg },
		scan: { running: false, total: 0, done: 0, hits: [] },
		watch: [],
		stats: [],
		history: [],
		...over,
	};
}

let stop: (() => void) | null = null;

function mount(awg?: WarpAWGParams, over: Partial<WarpScoutState> = {}): FreeVpnState {
	const st = createFreeVpnState();
	const s = scoutState(awg, over);
	st.ws = s;
	api.warpscoutState.mockResolvedValue(s);
	api.warpscoutTargets.mockResolvedValue([]);
	stop = st.start();
	render(WarpObfuscationSection, { st });
	return st;
}

const btn = (name: string | RegExp) => screen.getByRole('button', { name });
const dialog = () => document.body.querySelector('[role="dialog"]');
/** Колонки окна: в каждой — заголовки её групп. */
const columns = () =>
	[...document.body.querySelectorAll('.editor-cols > .editor-col')].map((col) =>
		[...col.querySelectorAll('h4')].map((h) => h.textContent?.trim()),
	);
const saveBtn = () => screen.getByRole<HTMLButtonElement>('button', { name: m.common_save() });

function attempt(n: number, awg: Partial<WarpAWGParams> = {}, over: Partial<WarpJunkAttempt> = {}): WarpJunkAttempt {
	return {
		attempt: n,
		awg: { signatureProfile: 'stun', jc: 4 + n, jmin: 20, jmax: 70, ...awg },
		profile: 'stun',
		working: 14,
		scanned: 15,
		total: 15,
		pct: 93,
		durationMs: 2000,
		...over,
	};
}

function junk(over: Partial<WarpFindJunkStatus> = {}): WarpFindJunkStatus {
	return { runId: 1, running: false, attempt: 0, maxAttempts: 8, thresholdPct: 95, attempts: [], ...over };
}

describe('WarpObfuscationSection', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		notifications.clearAll();
		warpFindJunkPush.set(null);
	});
	afterEach(() => {
		stop?.();
		stop = null;
		cleanup();
	});

	it('summarises signature, junk packets and AWG 3.1 options of the saved config', () => {
		mount({ ...BASE_AWG, disableCookies: true });
		expect(screen.getByRole('heading', { name: m.freevpn_obf_title() })).toBeTruthy();
		expect(screen.getByText(m.freevpn_obf_row_signature())).toBeTruthy();
		expect(screen.getByText('sip')).toBeTruthy();
		expect(screen.getByText('habr.com', { exact: false })).toBeTruthy();
		expect(screen.getByText('Jc 6 · 42–128')).toBeTruthy();
		expect(screen.getByText(m.freevpn_obf_row_awg31())).toBeTruthy();
		expect(screen.getByText(m.freevpn_obf_cookies_off())).toBeTruthy();
		expect(screen.getByText(m.freevpn_obf_trailers_off(), { exact: false })).toBeTruthy();
		// Значок версии: 3.1 из-за отключённых cookies.
		expect(screen.getByText('3.1')).toBeTruthy();
	});

	it('shows the progress of a running find-junk run', () => {
		mount(BASE_AWG, { findJunk: junk({ running: true, attempt: 3, maxAttempts: 8 }) });
		expect(screen.getByText(m.freevpn_obf_progress({ n: 3, max: 8 }), { exact: false })).toBeTruthy();
	});

	it('opens one wide window with «Параметры» and «Подбор» side by side from both buttons', async () => {
		mount();
		expect(dialog()).toBeNull();
		for (const open of [m.freevpn_obf_configure(), m.freevpn_obf_find()]) {
			await fireEvent.click(btn(open));
			expect(dialog()).not.toBeNull();
			expect(columns()).toEqual([[m.warpscout_awg_tab_params()], [m.warpscout_awg_tab_findjunk()]]);
			// Вкладок внутри окна больше нет: поля параметров и запуск подбора видны сразу.
			expect(document.body.querySelector('.tab')).toBeNull();
			expect(screen.getByLabelText<HTMLInputElement>('Jc').value).toBe('6');
			expect(btn(m.warpscout_findjunk_start_btn())).toBeTruthy();
			expect(document.body.querySelector<HTMLElement>('.modal-card')!.style.maxWidth).toContain('1100px');

			await fireEvent.click(btn(m.common_cancel()));
			await waitFor(() => expect(dialog()).toBeNull());
		}
	});

	it('shows a running find-junk next to the draft parameters', async () => {
		mount(BASE_AWG, { findJunk: junk({ running: true, attempt: 2 }) });
		await fireEvent.click(btn(m.freevpn_obf_configure()));
		expect(screen.getByLabelText<HTMLInputElement>('Jc').value).toBe('6');
		expect(btn(m.common_stop())).toBeTruthy();
	});

	it('closes at once on Cancel without edits and asks first with edits', async () => {
		mount();
		await fireEvent.click(btn(m.freevpn_obf_configure()));
		await fireEvent.click(btn(m.common_cancel()));
		await waitFor(() => expect(dialog()).toBeNull());
		expect(screen.queryByText(m.editor_discard_message())).toBeNull();

		await fireEvent.click(btn(m.freevpn_obf_configure()));
		const jc = screen.getByLabelText('Jc');
		await fireEvent.input(jc, { target: { value: '9' } });
		await fireEvent.click(btn(m.common_cancel()));
		expect(screen.getByText(m.editor_discard_message())).toBeTruthy();
		expect(dialog()).not.toBeNull();

		await fireEvent.click(btn(m.editor_discard_confirm()));
		await waitFor(() => expect(dialog()).toBeNull());
		expect(api.warpscoutSaveConfig).not.toHaveBeenCalled();
		// Сводка показывает сохранённое, правка не просочилась.
		expect(screen.getByText('Jc 6 · 42–128')).toBeTruthy();
		// Повторное открытие начинается с сохранённого.
		await fireEvent.click(btn(m.freevpn_obf_configure()));
		expect(screen.getByLabelText<HTMLInputElement>('Jc').value).toBe('6');
	});

	it('does not touch draft fields when the saved config changes under an open editor', async () => {
		const st = mount();
		await fireEvent.click(btn(m.freevpn_obf_configure()));
		await fireEvent.input(screen.getByLabelText('Jc'), { target: { value: '9' } });
		st.ws!.config = { ...st.ws!.config, awg: { ...BASE_AWG, jc: 7 } };
		await tick();
		expect(screen.getByLabelText<HTMLInputElement>('Jc').value).toBe('9');
	});

	it('stays clean when the awg is saved elsewhere under an open editor without edits', async () => {
		const st = mount();
		await fireEvent.click(btn(m.freevpn_obf_configure()));
		st.ws!.config = { ...st.ws!.config, awg: { ...BASE_AWG, jc: 7 } };
		await tick();
		expect(saveBtn().disabled).toBe(true);
		await fireEvent.click(btn(m.common_cancel()));
		expect(screen.queryByText(m.editor_discard_message())).toBeNull();
		await waitFor(() => expect(dialog()).toBeNull());
	});

	it('saves only the awg part of the saved config and closes', async () => {
		api.warpscoutSaveConfig.mockImplementation(async (cfg) => cfg);
		mount(BASE_AWG, {
			config: { profileMode: 'single', profiles: [], awg: BASE_AWG, autoRename: false },
		});
		await fireEvent.click(btn(m.freevpn_obf_configure()));
		expect(saveBtn().disabled).toBe(true);
		await fireEvent.input(screen.getByLabelText('Jc'), { target: { value: '9' } });
		expect(saveBtn().disabled).toBe(false);
		await fireEvent.click(saveBtn());

		await waitFor(() => expect(api.warpscoutSaveConfig).toHaveBeenCalledTimes(1));
		const sent = api.warpscoutSaveConfig.mock.calls[0][0];
		expect(sent.awg.jc).toBe(9);
		expect(sent.awg.generatedDomain).toBeUndefined();
		expect(sent.autoRename).toBe(false);
		await waitFor(() => expect(dialog()).toBeNull());
		expect(get(notifications).some((n) => n.message === m.warpscout_awg_saved())).toBe(true);
	});

	it('shows the AWG 3.1 badge in the summary only after cookies are disabled and saved', async () => {
		const scout = scoutState(BASE_AWG, { supportsAsc3: true, supportsKernelAwg31: true });
		api.warpscoutSaveConfig.mockImplementation(async (cfg) => {
			scout.config = cfg;
			return cfg;
		});
		mount(BASE_AWG, scout);
		api.warpscoutState.mockImplementation(async () => scout);
		expect(screen.queryByText('3.1')).toBeNull();
		await fireEvent.click(btn(m.freevpn_obf_configure()));
		await fireEvent.click(screen.getByLabelText(m.warpscout_awg31_cookies_label()));
		expect(screen.queryByText('3.1')).toBeNull();
		await fireEvent.click(saveBtn());
		await waitFor(() => expect(dialog()).toBeNull());
		expect(screen.getByText('3.1')).toBeTruthy();
		expect(screen.getByText(m.freevpn_obf_cookies_off())).toBeTruthy();
	});

	it('keeps the editor open when saving fails', async () => {
		api.warpscoutSaveConfig.mockRejectedValue(new Error('boom'));
		mount();
		await fireEvent.click(btn(m.freevpn_obf_configure()));
		await fireEvent.input(screen.getByLabelText('Jc'), { target: { value: '9' } });
		await fireEvent.click(saveBtn());
		await waitFor(() => expect(api.warpscoutSaveConfig).toHaveBeenCalledTimes(1));
		await waitFor(() => expect(saveBtn().disabled).toBe(false));
		expect(dialog()).not.toBeNull();
	});

	it('blocks Save on an invalid content padding', async () => {
		mount();
		await fireEvent.click(btn(m.freevpn_obf_configure()));
		await fireEvent.click(screen.getByLabelText(m.warpscout_awg3_padding_label()));
		const pad = screen.getByPlaceholderText(m.warpscout_awg3_padding_placeholder());
		await fireEvent.input(pad, { target: { value: '5-1' } });
		expect(screen.getByText(m.warpscout_awg3_padding_invalid())).toBeTruthy();
		expect(saveBtn().disabled).toBe(true);
		await fireEvent.input(pad, { target: { value: '10-100' } });
		expect(saveBtn().disabled).toBe(false);
	});

	it('describes the editor and hides field explanations behind «?»', async () => {
		mount();
		await fireEvent.click(btn(m.freevpn_obf_configure()));
		expectEditorDescription(m.warpscout_awg_pop_title(), m.freevpn_drawer_desc_obf());
		await expectFieldHelp(m.warpscout_awg_sig_label(), m.warpscout_awg_hint());
		await fireEvent.click(screen.getByLabelText(m.warpscout_awg_domain_label()));
		await fireEvent.click(screen.getByRole('option', { name: /custom|свой|Свой/i }));
		await expectFieldHelp(m.warpscout_awg_domain_label(), m.warpscout_awg_domain_custom_hint());
	});

	it('AWG 3.0/3.1 options are switches with the compatibility note behind «?»', async () => {
		mount(BASE_AWG, { supportsAsc3: false, supportsKernelAwg31: true });
		await fireEvent.click(btn(m.freevpn_obf_configure()));
		const jitter = screen.getByLabelText<HTMLInputElement>(m.warpscout_awg3_jitter_label());
		expect(jitter.type).toBe('checkbox');
		expect(jitter.closest('.toggle-container')).not.toBeNull();
		await expectFieldHelp(m.warpscout_awg3_jitter_label(), m.warpscout_awg3_fw_hint());
		await expectFieldHelp(m.warpscout_awg31_cookies_label(), m.warpscout_awg31_compat_kernel_only());
		// Esc у подсказки не закрыл окно.
		expect(dialog()).not.toBeNull();
		expect(screen.queryByText(m.warpscout_awg31_warp_warn())).toBeNull();
		await fireEvent.click(screen.getByLabelText(m.warpscout_awg31_trailers_label()));
		expect(screen.getByText(m.warpscout_awg31_warp_warn())).toBeTruthy();
	});

	it('blocks Save on invalid custom domains', async () => {
		mount();
		await fireEvent.click(btn(m.freevpn_obf_configure()));
		await fireEvent.click(screen.getByLabelText(m.warpscout_awg_domain_label()));
		await fireEvent.click(screen.getByRole('option', { name: /custom|свой|Свой/i }));
		const input = screen.getByPlaceholderText(m.warpscout_awg_domain_custom_placeholder());
		await fireEvent.input(input, { target: { value: 'not a domain' } });
		expect(screen.getByText(m.warpscout_awg_domain_invalid())).toBeTruthy();
		expect(saveBtn().disabled).toBe(true);
	});

	it('copies obfuscation from an existing tunnel into the draft, not the summary', async () => {
		mount(BASE_AWG, {
			obfuscationSources: [
				{
					id: 'awg20',
					name: 'NuxtAWG',
					iface: 'opkgtun20',
					mode: 'kernel',
					running: true,
					isWarp: false,
					awg: { signatureProfile: 'custom', jc: 6, jmin: 15, jmax: 65, i1: '<b 0xdead><r 4>' },
				},
			],
		});
		await fireEvent.click(btn(m.freevpn_obf_configure()));
		await fireEvent.click(screen.getByLabelText(m.warpscout_awg_copy_label()));
		await fireEvent.click(screen.getByRole('option', { name: /NuxtAWG/ }));
		await tick();
		expect(screen.getByLabelText<HTMLInputElement>('Jmin').value).toBe('15');
		expect(saveBtn().disabled).toBe(false);
		expect(screen.getByText('Jc 6 · 42–128')).toBeTruthy();
	});

	const ACCOUNT: WarpAccount = {
		id: 'dev-1',
		warpPlus: false,
		accountType: 'free',
		addressV4: '172.16.0.2',
		addressV6: '',
		publicKey: 'pub',
		peerPublicKey: 'peer',
		createdAt: '2026-11-12T10:00:00Z',
	};
	const junkBlocked: [string, Partial<WarpScoutState>, () => string][] = [
		['no engine', { account: ACCOUNT, engine: { path: '/x', available: false } }, () => m.warpscout_err_engine_missing()],
		['no account', {}, () => m.warpscout_scan_need_account_hint()],
		[
			'search running',
			{ account: ACCOUNT, scan: { running: true, owner: 'manual', total: 10, done: 1, hits: [] } },
			() => m.warpscout_err_busy(),
		],
	];
	it.each(junkBlocked)('blocks the find-junk start and says why: %s', async (_name, over, reason) => {
		mount(BASE_AWG, over);
		await fireEvent.click(btn(m.freevpn_obf_find()));
		const start = btn(m.warpscout_findjunk_start_btn()) as HTMLButtonElement;
		expect(start.disabled).toBe(true);
		expect(start.getAttribute('title')).toBe(reason());
		expect(screen.getByText(reason())).toBeTruthy();
	});

	it('does not explain a block when the find-junk start is open', async () => {
		mount(BASE_AWG, { account: ACCOUNT });
		await fireEvent.click(btn(m.freevpn_obf_find()));
		const start = btn(m.warpscout_findjunk_start_btn()) as HTMLButtonElement;
		expect(start.disabled).toBe(false);
		expect(start.hasAttribute('title')).toBe(false);
	});

	it('keeps the draft parameters when a run starts under the open editor', async () => {
		mount();
		await fireEvent.click(btn(m.freevpn_obf_configure()));
		await fireEvent.input(screen.getByLabelText('Jc'), { target: { value: '9' } });
		warpFindJunkPush.set(junk({ running: true, attempt: 1 }));
		await tick();
		expect(btn(m.common_stop())).toBeTruthy();
		expect(screen.getByLabelText<HTMLInputElement>('Jc').value).toBe('9');
	});

	it('streams attempts, guards zero/incomplete results and applies the best one', async () => {
		const st = mount();
		await fireEvent.click(btn(m.freevpn_obf_find()));

		warpFindJunkPush.set(
			junk({
				attempt: 2,
				attempts: [
					attempt(1, { signatureProfile: 'dns' }, { working: 0, pct: 0 }),
					attempt(2, {}, { working: 10, pct: 67, incomplete: true }),
				],
			}),
		);
		await tick();
		expect(dialog()!.querySelectorAll('.junk-row').length).toBe(2);
		expect(dialog()!.textContent).toMatch(/неполн\.|partial/);
		expect(dialog()!.querySelector('.fj-foot button')).toBeNull();

		const best = attempt(1, { jc: 6, jmin: 30, jmax: 90, i1: '<b 0xabcd>' });
		const valid = junk({ runId: 2, attempt: 1, attempts: [best], best });
		api.warpscoutFindJunkApply.mockResolvedValue(best.awg);
		api.warpscoutState.mockResolvedValue(
			scoutState(best.awg, { findJunk: { ...valid, applied: true, appliedAttempt: 1 } }),
		);
		warpFindJunkPush.set(valid);
		await tick();

		await fireEvent.click(dialog()!.querySelector<HTMLButtonElement>('.fj-foot button')!);
		await waitFor(() => expect(api.warpscoutFindJunkApply).toHaveBeenCalledTimes(1));
		// Применённая попытка стала сохранённой, а поля открытого окна приняли её.
		await waitFor(() => expect(st.ws!.config.awg.jc).toBe(6));
		await waitFor(() => expect(screen.getByLabelText<HTMLInputElement>('Jc').value).toBe('6'));
		expect(saveBtn().disabled).toBe(true);
		expect(api.warpscoutSaveConfig).not.toHaveBeenCalled();
		expect(get(notifications).some((n) => n.message === m.warpscout_findjunk_applied_ok())).toBe(true);
	});

	it('turns spellcheck off in the domain and content padding fields', async () => {
		const st = mount({ ...BASE_AWG, signatureHostPreset: 'custom', signatureDomain: 'a.com', contentPadding: '10-100' });
		st.junkForm.hostPreset = 'custom';
		await fireEvent.click(btn(m.freevpn_obf_configure()));
		const fields = [
			...screen.getAllByPlaceholderText<HTMLInputElement>(m.warpscout_awg_domain_custom_placeholder()),
			screen.getByPlaceholderText<HTMLInputElement>(m.warpscout_awg3_padding_placeholder()),
		];
		// Свой домен в «Параметрах», свои домены в «Подборе», паддинг.
		expect(fields).toHaveLength(3);
		for (const f of fields) expect(f.getAttribute('spellcheck')).toBe('false');
	});

	it('asks before an attempt overwrites unsaved «Параметры»', async () => {
		mount();
		await fireEvent.click(btn(m.freevpn_obf_configure()));
		await fireEvent.input(screen.getByLabelText('Jc'), { target: { value: '12' } });
		const best = attempt(1, { jc: 7, jmin: 31, jmax: 91 });
		api.warpscoutFindJunkApply.mockResolvedValue(best.awg);
		warpFindJunkPush.set(junk({ runId: 2, attempt: 1, attempts: [best], best }));
		await tick();

		await fireEvent.click(dialog()!.querySelector<HTMLButtonElement>('.fj-foot button')!);
		expect(await screen.findByText(m.freevpn_findjunk_overwrite_title())).toBeTruthy();
		expect(api.warpscoutFindJunkApply).not.toHaveBeenCalled();

		await fireEvent.click(btn(m.routing_page_stay()));
		await waitFor(() => expect(screen.queryByText(m.freevpn_findjunk_overwrite_title())).toBeNull());
		expect(api.warpscoutFindJunkApply).not.toHaveBeenCalled();
		expect(screen.getByLabelText<HTMLInputElement>('Jc').value).toBe('12');

		await fireEvent.click(dialog()!.querySelector<HTMLButtonElement>('.fj-foot button')!);
		await fireEvent.click(await screen.findByRole('button', { name: m.freevpn_findjunk_overwrite_confirm() }));
		await waitFor(() => expect(api.warpscoutFindJunkApply).toHaveBeenCalledTimes(1));
	});

	it('shows the applied attempt even when the reload after applying fails', async () => {
		const st = mount();
		await fireEvent.click(btn(m.freevpn_obf_find()));
		const best = attempt(1, { jc: 7, jmin: 31, jmax: 91 });
		api.warpscoutFindJunkApply.mockResolvedValue(best.awg);
		api.warpscoutState.mockRejectedValue(new Error('offline'));
		warpFindJunkPush.set(junk({ runId: 2, attempt: 1, attempts: [best], best }));
		await tick();

		await fireEvent.click(dialog()!.querySelector<HTMLButtonElement>('.fj-foot button')!);
		await waitFor(() => expect(api.warpscoutFindJunkApply).toHaveBeenCalledTimes(1));
		await waitFor(() => expect(st.loadError).toEqual(new Error('offline')));
		expect(st.ws!.config.awg.jc).toBe(7);
		expect(screen.getByLabelText<HTMLInputElement>('Jc').value).toBe('7');
	});

	it('takes an attempt applied elsewhere (SSE) into the open editor fields', async () => {
		const a1 = attempt(1);
		const a2 = attempt(2);
		const fj = junk({ runId: 3, attempts: [a1, a2], best: a1, applied: true, appliedAttempt: 1 });
		const st = mount(a1.awg, { findJunk: fj });
		await fireEvent.click(btn(m.freevpn_obf_configure()));
		await fireEvent.input(screen.getByLabelText('Jc'), { target: { value: '12' } });

		warpFindJunkPush.set({ ...fj, appliedAttempt: 2 });
		await tick();
		await waitFor(() => expect(st.ws!.config.awg.jc).toBe(a2.awg.jc));
		await waitFor(() =>
			expect(screen.getByLabelText<HTMLInputElement>('Jc').value).toBe(String(a2.awg.jc)),
		);
	});

	it('lets the user pick another attempt and passes its number on apply', async () => {
		const a1 = attempt(1, { i1: '<b 0x11>' });
		const a2 = attempt(2, { signatureProfile: 'dns', i1: '<b 0x22>' }, { pct: 87 });
		mount(a1.awg, {
			findJunk: junk({ runId: 10, attempt: 2, maxAttempts: 4, attempts: [a1, a2], best: a1, applied: true, appliedAttempt: 1 }),
		});
		await fireEvent.click(btn(m.freevpn_obf_find()));
		const rows = dialog()!.querySelectorAll<HTMLButtonElement>('.junk-row');
		expect(rows).toHaveLength(2);
		expect(dialog()!.querySelector('.fj-foot button')).toBeNull();

		await fireEvent.click(rows[1]);
		const apply = await waitFor(() => {
			const b = dialog()!.querySelector<HTMLButtonElement>('.fj-foot button');
			expect(b).not.toBeNull();
			return b!;
		});
		api.warpscoutFindJunkApply.mockResolvedValueOnce(a2.awg);
		await fireEvent.click(apply);
		await waitFor(() =>
			expect(api.warpscoutFindJunkApply).toHaveBeenCalledWith(expect.objectContaining({ attempt: 2 })),
		);
	});

	it('keeps find-junk form fields and the picked attempt after the editor is closed and reopened', async () => {
		const fj = junk({ runId: 5, attempt: 2, attempts: [attempt(1), attempt(2)], best: attempt(1) });
		mount(BASE_AWG, { findJunk: fj });
		const nums = () => [...document.body.querySelectorAll<HTMLInputElement>('.findjunk-box input[type="number"]')];
		const pressed = () =>
			[...document.body.querySelectorAll<HTMLButtonElement>('.junk-row')].map((b) => b.getAttribute('aria-pressed'));

		await fireEvent.click(btn(m.freevpn_obf_find()));
		await fireEvent.input(nums()[0], { target: { value: '7' } });
		await fireEvent.input(nums()[1], { target: { value: '80' } });
		await fireEvent.click(document.body.querySelectorAll<HTMLButtonElement>('.junk-row')[1]);
		expect(pressed()).toEqual(['false', 'true']);

		await fireEvent.click(btn(m.common_cancel()));
		await waitFor(() => expect(dialog()).toBeNull());
		await fireEvent.click(btn(m.freevpn_obf_find()));
		expect(nums().map((i) => i.value)).toEqual(['7', '80']);
		expect(pressed()).toEqual(['false', 'true']);

		// Новый запуск сбрасывает выбор попытки, но не поля формы.
		warpFindJunkPush.set({ ...fj, runId: 6 });
		await tick();
		expect(pressed()).toEqual(['true', 'false']);
		expect(nums()[0].value).toBe('7');
	});
});
