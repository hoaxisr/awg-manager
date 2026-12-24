import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import type { GetWarpStatus } from './api';
import { steps } from './view';
import WarpProgress from './WarpProgress.svelte';

const run = (over: Partial<GetWarpStatus>): GetWarpStatus => ({
	runId: 7,
	startedAtUnix: 100,
	running: true,
	stage: 'account',
	maskTotal: 0,
	accountCreated: false,
	aborted: false,
	...over,
});
const show = (gw: GetWarpStatus, over = {}) => ({
	props: { steps: steps(gw), title: 'WARP 2', runId: gw.runId, stopping: false, onstop: vi.fn(), ...over },
});
const lines = () => screen.getAllByRole('listitem').map((li) => `${li.textContent}:${li.className.split(' ')[0]}`);

afterEach(cleanup);

describe('WarpProgress', () => {
	it('progress marks done, current and pending steps', () => {
		const { container } = render(WarpProgress, show(run({ stage: 'search' })));
		expect(lines()).toEqual(['Регистрируем аккаунт:done', 'Ищем быстрый сервер:now', 'Создаём подключение:todo']);
		const current = container.querySelectorAll('[aria-current="step"]');
		expect([...current].map((li) => li.textContent)).toEqual(['Ищем быстрый сервер']);
		expect(container.textContent).toContain('WARP 2');
	});

	it('names masking and switching', () => {
		render(WarpProgress, show(run({ stage: 'swap', targetId: 't-1', maskTotal: 5 })));
		expect(lines()).toEqual(['Ищем быстрый сервер:done', 'Подбираем маскировку:done', 'Переключаем подключение:now']);
	});

	it('cancel sends the runId it was shown', async () => {
		const onstop = vi.fn();
		const { rerender } = render(WarpProgress, show(run({}), { onstop }));
		await fireEvent.click(screen.getByRole('button', { name: 'Отменить' }));
		expect(onstop.mock.calls).toEqual([[7]]);
		await rerender({ stopping: true });
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Отменить' }).disabled).toBe(true);
	});
});
