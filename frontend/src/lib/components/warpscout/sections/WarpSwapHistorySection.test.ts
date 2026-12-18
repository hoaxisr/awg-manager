import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { WarpScoutState, WarpSwapEvent } from '$lib/types/warpscout';

const api = vi.hoisted(() => ({
	warpscoutState: vi.fn(),
	warpscoutTargets: vi.fn(),
	warpscoutClearHistory: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));

import { createFreeVpnState } from '../freeVpnState.svelte';
import WarpSwapHistorySection from './WarpSwapHistorySection.svelte';
import historySource from './WarpSwapHistorySection.svelte?raw';
import { phoneGrid } from '$lib/test-utils/cssRules';
import { humanizeSwapReason } from '../warpscoutUi';

function swap(over: Partial<WarpSwapEvent> = {}): WarpSwapEvent {
	return {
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
		...over,
	};
}

function scoutState(history: WarpSwapEvent[]): WarpScoutState {
	return {
		engine: { path: '/opt/sbin/awgm-warpscout', available: true },
		account: null,
		accountUnreadable: false,
		config: { profileMode: 'single', profiles: [], awg: { signatureProfile: 'quic_initial', jc: 4, jmin: 40, jmax: 70 } },
		scan: { running: false, total: 0, done: 0, hits: [] },
		watch: [],
		stats: [],
		history,
	};
}

let stop: (() => void) | null = null;

function mount(history: WarpSwapEvent[]) {
	const st = createFreeVpnState();
	st.ws = scoutState(history);
	api.warpscoutState.mockResolvedValue(st.ws);
	api.warpscoutTargets.mockResolvedValue([]);
	stop = st.start();
	return render(WarpSwapHistorySection, { st });
}

describe('WarpSwapHistorySection', () => {
	beforeEach(() => vi.clearAllMocks());
	afterEach(() => {
		stop?.();
		stop = null;
		cleanup();
	});

	it('shows the number of swaps next to the heading', () => {
		mount([swap(), swap({ at: '2026-11-14T09:00:00Z' })]);
		const heading = screen.getByRole('heading', { name: m.freevpn_history_title() });
		expect(heading.parentElement?.textContent).toContain('2');
	});

	it('on a phone keeps the reason and the error in the row', () => {
		mount([swap({ ok: false, error: 'trace timeout' })]);
		const row = document.querySelector('tbody tr')!;
		const grid = phoneGrid(historySource, row);
		expect(row.querySelector('.swap-error')).not.toBeNull();
		expect(grid.hidden.some((el) => el.matches('.col-reason, .swap-error'))).toBe(false);
		expect(grid.cells.get('reason')?.classList.contains('col-reason')).toBe(true);
		// Скрытие страны на телефоне живое, а не мёртвый селектор.
		expect(grid.hidden).toEqual([row.querySelector('.col-loc')]);
	});

	it('shows a plate when there were no swaps', () => {
		mount([]);
		expect(screen.getByRole('heading', { name: m.freevpn_history_title() })).toBeTruthy();
		expect(screen.getByText(m.warpscout_no_swaps_yet())).toBeTruthy();
		expect(screen.queryByRole('table')).toBeNull();
		expect(screen.queryByRole('button', { name: m.freevpn_history_clear() })).toBeNull();
	});

	it('lists swaps with endpoints, humanized reason and the result', () => {
		mount([swap(), swap({ ok: false, error: 'no handshake', at: '2026-11-14T09:00:00Z' })]);
		const rows = screen.getAllByRole('row').slice(1);
		expect(rows).toHaveLength(2);
		expect(within(rows[0]).getByText('WARP HEL')).toBeTruthy();
		expect(rows[0].textContent).toContain('162.159.192.1:500');
		expect(rows[0].textContent).toContain('162.159.192.2:2408');
		expect(within(rows[0]).getByText(m.freevpn_swap_ok())).toBeTruthy();
		const err = within(rows[1]).getByText(m.freevpn_swap_err());
		expect(err.closest('[title]')?.getAttribute('title')).toBe('no handshake');
		// Причина и ошибка — текстом в строке, а не только подсказкой.
		const reason = within(rows[1]).getByText(humanizeSwapReason('trace timeout'), { exact: false });
		expect(reason.closest('td')?.classList.contains('col-reason')).toBe(true);
		expect(within(rows[1]).getByText(humanizeSwapReason('no handshake'))).toBeTruthy();
	});

	it('asks with the count before clearing and reloads the state', async () => {
		mount([swap(), swap({ at: '2026-11-14T09:00:00Z' })]);
		await fireEvent.click(screen.getByRole('button', { name: m.freevpn_history_clear() }));
		expect(api.warpscoutClearHistory).not.toHaveBeenCalled();
		expect(screen.getByText(m.warpscout_confirm_clear_history_msg({ count: 2 }))).toBeTruthy();

		api.warpscoutClearHistory.mockResolvedValue({ ok: true });
		api.warpscoutState.mockResolvedValue(scoutState([]));
		await fireEvent.click(screen.getByRole('button', { name: m.warpscout_clear_history_confirm() }));

		await waitFor(() => expect(api.warpscoutClearHistory).toHaveBeenCalledTimes(1));
		await waitFor(() => expect(screen.getByText(m.warpscout_no_swaps_yet())).toBeTruthy());
	});
});
