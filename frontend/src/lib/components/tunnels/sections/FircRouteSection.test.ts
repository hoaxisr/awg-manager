import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';

const { api, stop, notifications } = vi.hoisted(() => ({
	api: {
		fircGetRouteTunnels: vi.fn(),
		fircGetRouteStates: vi.fn(),
		fircPutRouteTunnels: vi.fn(),
		fircRestartRouteTunnel: vi.fn(),
	},
	stop: vi.fn(),
	notifications: { error: vi.fn(), success: vi.fn() },
}));
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$lib/api/client', () => ({ api }));
vi.mock('$lib/stores/notifications', () => ({ notifications }));
vi.mock('$lib/utils/visiblePoll', () => ({
	startVisiblePoll: vi.fn((tick: () => void) => {
		void tick();
		return stop;
	}),
}));

import { goto } from '$app/navigation';
import { ApiNetworkError } from '$lib/api/clientCore';
import FircRouteSection from './FircRouteSection.svelte';
import type { FircRouteState, FircRouteTunnel } from '$lib/types/firc';

const tun = (id: string, enable = false): FircRouteTunnel =>
	({ id, description: `Desc ${id}`, device: `dev-${id}`, enable });
const st = (id: string): FircRouteState =>
	({ id, status: 'up', since: 0, rxBps: 0, txBps: 0 }) as unknown as FircRouteState;

function setup(list = [tun('a'), tun('b')]) {
	api.fircGetRouteTunnels.mockResolvedValue(list);
	api.fircGetRouteStates.mockResolvedValue(list.map((t) => st(t.id)));
	api.fircPutRouteTunnels.mockResolvedValue(undefined);
	api.fircRestartRouteTunnel.mockResolvedValue(undefined);
}

const switches = () => screen.getAllByRole('checkbox').map((el) => el as HTMLInputElement);

beforeEach(() => vi.clearAllMocks());

describe('FircRouteSection', () => {
	it('монтаж: читает туннели и состояния, рисует строки', async () => {
		setup();
		render(FircRouteSection, { props: { query: '' } });
		await screen.findByText('Desc a');
		expect(screen.getByText('Desc b')).toBeTruthy();
		expect(api.fircGetRouteTunnels).toHaveBeenCalled();
		expect(api.fircGetRouteStates).toHaveBeenCalled();
	});

	it('шапка: Устройство, Узел, Состояние, Трафик', async () => {
		setup();
		render(FircRouteSection, { props: { query: '' } });
		await screen.findByText('Desc a');
		for (const l of ['Устройство', 'Узел', 'Состояние', 'Трафик']) expect(screen.getByRole('columnheader', { name: l })).toBeTruthy();
		expect(screen.queryByRole('columnheader', { name: 'Тип' })).toBeNull();
	});

	it('счётчик в шапке — число строк после поиска', async () => {
		setup();
		const { container } = render(FircRouteSection, { props: { query: 'Desc a' } });
		await screen.findByText('Desc a');
		expect(container.querySelector('.section-count')?.textContent).toBe('1');
	});

	it('переключение блокирует все переключатели до конца PUT, потом перечитывает', async () => {
		setup();
		let release!: () => void;
		api.fircPutRouteTunnels.mockImplementation(() => new Promise<void>((r) => (release = r)));
		render(FircRouteSection, { props: { query: '' } });
		await screen.findByText('Desc a');
		const reads = api.fircGetRouteTunnels.mock.calls.length;
		await fireEvent.click(switches()[0]);
		await waitFor(() => expect(api.fircPutRouteTunnels).toHaveBeenCalledTimes(1));
		expect(switches().every((s) => s.disabled)).toBe(true);
		release();
		await waitFor(() => expect(switches().every((s) => !s.disabled)).toBe(true));
		expect(api.fircGetRouteTunnels.mock.calls.length).toBeGreaterThan(reads + 1);
	});

	it('второй клик во время PUT игнорируется', async () => {
		setup();
		let release!: () => void;
		api.fircPutRouteTunnels.mockImplementation(() => new Promise<void>((r) => (release = r)));
		render(FircRouteSection, { props: { query: '' } });
		await screen.findByText('Desc a');
		await fireEvent.click(switches()[0]);
		await waitFor(() => expect(api.fircPutRouteTunnels).toHaveBeenCalledTimes(1));
		await fireEvent.click(switches()[1]);
		release();
		await waitFor(() => expect(switches().every((s) => !s.disabled)).toBe(true));
		expect(api.fircPutRouteTunnels).toHaveBeenCalledTimes(1);
	});

	it('PUT reject: уведомление, переключатель вернулся, список перечитан', async () => {
		setup();
		api.fircPutRouteTunnels.mockRejectedValue(new Error('boom'));
		render(FircRouteSection, { props: { query: '' } });
		await screen.findByText('Desc a');
		const reads = api.fircGetRouteTunnels.mock.calls.length;
		await fireEvent.click(switches()[0]);
		await waitFor(() => expect(notifications.error).toHaveBeenCalledWith('Не удалось включить «Desc a»: роутер вернул ошибку', { details: 'boom' }));
		await waitFor(() => expect(api.fircGetRouteTunnels.mock.calls.length).toBeGreaterThan(reads + 1));
		await waitFor(() => expect(switches()[0].checked).toBe(false));
	});

	it('демон молчит: серый блок без таблицы', async () => {
		setup();
		api.fircGetRouteStates.mockRejectedValue(new Error('down'));
		render(FircRouteSection, { props: { query: '' } });
		await screen.findByText('AWGM Route не отвечает');
		expect(screen.queryByRole('table')).toBeNull();
	});

	it('меню: Открыть и Перезапустить', async () => {
		setup();
		render(FircRouteSection, { props: { query: '' } });
		await screen.findByText('Desc a');
		await fireEvent.click(screen.getAllByRole('button', { name: 'Действия' })[0]);
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Открыть' }));
		expect(goto).toHaveBeenCalledWith('/routing?tab=firc&firc=tunnels');
		await fireEvent.click(screen.getAllByRole('button', { name: 'Действия' })[0]);
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Перезапустить' }));
		expect(api.fircRestartRouteTunnel).toHaveBeenCalledWith('a');
		expect(notifications.error).not.toHaveBeenCalled();
	});

	it('перезапуск не вышел: имя туннеля и причина, а не голый текст', async () => {
		setup();
		api.fircRestartRouteTunnel.mockRejectedValue(new ApiNetworkError());
		render(FircRouteSection, { props: { query: '' } });
		await screen.findByText('Desc a');
		await fireEvent.click(screen.getAllByRole('button', { name: 'Действия' })[0]);
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Перезапустить' }));
		await waitFor(() =>
			expect(notifications.error).toHaveBeenCalledWith('Не удалось перезапустить «Desc a»: панель не отвечает', { details: undefined }),
		);
	});

	it('размонтирование останавливает опрос', async () => {
		setup();
		const { unmount } = render(FircRouteSection, { props: { query: '' } });
		await screen.findByText('Desc a');
		unmount();
		expect(stop).toHaveBeenCalled();
	});
});
