import { afterEach, beforeEach, describe, it, expect, vi } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';
import type { ComponentProps } from 'svelte';

const api = vi.hoisted(() => ({
	serverListenState: vi.fn(),
	serverListenChange: vi.fn(),
	getAllInterfaces: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));
vi.mock('$lib/stores/notifications', () => ({ notifications: { success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() } }));

import Host from './PageStateTestHost.svelte';
import HttpServerCard from './HttpServerCard.svelte';
import PingTargetsCard from './PingTargetsCard.svelte';

type Cards = ComponentProps<typeof Host>['cards'];
const pending = () => new Promise<never>(() => {});

/** Смонтировать карточки; `leave` — уйти со вкладки и вернуться. */
function tab(cards: Cards) {
	const view = render(Host, { props: { shown: true, cards } });
	return {
		...view,
		leave: async () => {
			await view.rerender({ shown: false, cards });
			await view.rerender({ shown: true, cards });
		},
	};
}

beforeEach(() => {
	vi.clearAllMocks();
	api.serverListenState.mockResolvedValue({ port: 2222, interfaces: [], boundAddrs: ['192.168.1.1:2222'], pendingConfirm: false });
	api.getAllInterfaces.mockResolvedValue([]);
});
afterEach(() => vi.restoreAllMocks());

// Смонтирована только активная вкладка — её формы снимаются при переключении.
describe('черновики страницы настроек', () => {
	const ping = (target: string): Cards => [{ component: PingTargetsCard, props: { target, url: 'http://a/204', onsave: () => {} } }];
	const icmp = () => screen.getAllByRole<HTMLInputElement>('textbox')[0];

	it('несохранённый ввод переживает уход со вкладки и возврат', async () => {
		const { leave } = tab(ping('8.8.8.8'));
		await fireEvent.input(icmp(), { target: { value: '1.1.1.1' } });
		await leave();
		expect(icmp().value).toBe('1.1.1.1');
	});

	it('сохранённый черновик забыт: дальше поле следует за настройкой', async () => {
		const { rerender } = tab(ping('8.8.8.8'));
		await fireEvent.input(icmp(), { target: { value: '1.1.1.1' } });
		await rerender({ shown: true, cards: ping('1.1.1.1') });
		await rerender({ shown: true, cards: ping('9.9.9.9') });
		expect(icmp().value).toBe('9.9.9.9');
	});

	it('черновик живёт столько же, сколько страница', async () => {
		const first = tab(ping('8.8.8.8'));
		await fireEvent.input(icmp(), { target: { value: '1.1.1.1' } });
		first.unmount();
		tab(ping('8.8.8.8'));
		expect(icmp().value).toBe('8.8.8.8');
	});
});

describe('идущая операция переживает уход со вкладки: вторую не запустить', () => {
	const button = (name: string | RegExp) => screen.getByRole<HTMLButtonElement>('button', { name });

	it('адрес панели', async () => {
		api.serverListenChange.mockReturnValue(pending());
		const { leave } = tab([{ component: HttpServerCard }]);
		await waitFor(() => expect(document.getElementById('hs-port')).toBeTruthy());
		await fireEvent.input(document.getElementById('hs-port')!, { target: { value: '3333' } });
		await fireEvent.click(button('Применить'));
		await fireEvent.click(screen.getAllByRole('button', { name: 'Применить' }).at(-1)!);
		await waitFor(() => expect(api.serverListenChange).toHaveBeenCalledTimes(1));
		await leave();
		expect(button('Применяем…').disabled).toBe(true);
	});
});
