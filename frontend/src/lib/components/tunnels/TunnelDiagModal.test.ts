// Окно «Найти неисправность»: начинается с открытием, прошлый итог за новый не выдаёт.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { stream } from '$lib/test-utils/coreStream';

const h = vi.hoisted(() => ({ get: vi.fn(), run: vi.fn() }));
vi.mock('$lib/api/events', () => import('$lib/test-utils/coreStream'));
vi.mock('$lib/api/diagnostics', () => ({ getDiagnostics: h.get, runDiagnostics: h.run }));

import TunnelDiagModal from './TunnelDiagModal.svelte';

const view = (state: string, sec: number | null) => ({
	state,
	startedAt: 1,
	finishedAt: null,
	groups: [
		{ tunnel: null, checks: [{ id: 'wan', state: 'ok', code: 'none' }] },
		{ tunnel: { id: 't1', name: 'WARP' }, checks: sec === null ? null : [{ id: 'mtu', state: 'ok', code: 'same', args: { mtu: sec } }] },
	],
});
const show = () => render(TunnelDiagModal, { tunnel: { id: 't1', name: 'WARP' }, onclose: vi.fn() });
const again = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Проверить ещё раз' });

beforeEach(() => vi.resetAllMocks());

describe('TunnelDiagModal', () => {
	it('проверки только этого туннеля; пока идут — прошлого итога нет', async () => {
		let accept!: () => void;
		h.run.mockReturnValue(new Promise<void>((ok) => (accept = ok)));
		h.get.mockResolvedValue(view('done', 1111));
		show();
		expect(h.run).toHaveBeenCalledWith({ tunnel: 't1' });
		await waitFor(() => expect(h.get).toHaveBeenCalled());
		await Promise.resolve();
		expect(screen.queryByText('1111')).toBeNull();
		expect(again().disabled).toBe(true);

		h.get.mockResolvedValue(view('running', null));
		accept();
		await waitFor(() => expect(h.get).toHaveBeenCalledTimes(2));
		expect(screen.getByText('Проверяется…')).toBeTruthy();

		await waitFor(() => expect(stream.get('diagnostics')?.size).toBe(1));
		stream.get('diagnostics')!.forEach((fn) => fn(view('done', 1420)));
		await waitFor(() => expect(screen.getByText('1420')).toBeTruthy());
		expect(screen.getAllByRole('row')).toHaveLength(2);
		await fireEvent.click(again());
		expect(h.run).toHaveBeenCalledTimes(2);
	});

	it('не началась — причина и «Повторить»', async () => {
		h.get.mockResolvedValue(view('running', null));
		h.run.mockRejectedValue(new Error('диагностика уже идёт'));
		show();
		await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('диагностика уже идёт'));
		h.run.mockResolvedValue(undefined);
		await fireEvent.click(screen.getByRole('button', { name: 'Повторить' }));
		await waitFor(() => expect(screen.queryByRole('alert')).toBeNull());
	});
});
