// Карточка «Прокси»: строки, выключатель, задержка; загрузка куска модуля.
import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import type { OverviewProxies, OverviewProxy } from '$lib/components/routing/proxy/overview';
import { m } from '$lib/i18n';
import { flush } from '$lib/test-utils/flush';
import ProxiesCard from './ProxiesCard.svelte';
import ProxiesFeed, { FEEDS } from './ProxiesFeed.svelte';

const history = vi.hoisted(() => vi.fn());
vi.mock('$lib/api/events', async () => (await import('$lib/stores/fakeStream')).eventsMock);
vi.mock('$lib/api/system', () => ({ getTraffic: history }));
history.mockResolvedValue({ step: 10, start: 0, tunnels: {}, proxies: [] });

const row = (id: string, over: Partial<OverviewProxy> = {}): OverviewProxy => ({
	id,
	name: id,
	href: `/engine/shoes/proxy/${id}`,
	meta: 'Подписка',
	on: true,
	busy: false,
	locked: false,
	...over,
});
const view = (rows: OverviewProxy[], over: Partial<OverviewProxies> = {}): OverviewProxies => ({
	rows,
	href: '/engine/shoes/proxy',
	add: '/engine/shoes/proxy?add',
	toggle: vi.fn(),
	...over,
});

afterEach(cleanup);

describe('карточка «Прокси»', () => {
	// Мутации: задержка не та; «нет ответа» не красным или при известной задержке; выключенный с задержкой; прочерк у непроверенного.
	it('shows the delay, the silence and the node, and nothing of an off proxy', () => {
		render(ProxiesCard, {
			engine: 'shoes',
			view: view([
				row('ok', { ms: 61, via: 'Амстердам', badge: { state: 'ok', text: 'Работает' } }),
				row('dead', { silent: true }),
				row('new'),
				row('off', { on: false, ms: 9 }),
			]),
		});
		const items = screen.getAllByRole('listitem');
		expect(items[0]).toHaveTextContent(/61\s*мс/);
		expect(items[0]).toHaveTextContent(m.overview_proxy_via({ name: 'Амстердам' }));
		expect(items[1].querySelector('.latency.silent')).toHaveTextContent(m.tunnel_check_silent());
		expect(items[2].querySelector('.latency')).toBeNull();
		expect(items[3].querySelector('.latency')).toBeNull();
		expect(screen.getByRole('link', { name: 'ok' })).toHaveAttribute('href', '/engine/shoes/proxy/ok');
	});

	// Мутации: переключатель не зовёт запись; запертый нажимается; «Добавить» без права.
	it('writes through the view and hides what is not allowed', async () => {
		const toggle = vi.fn();
		render(ProxiesCard, { engine: 'shoes', view: view([row('a'), row('b', { locked: true })], { toggle, add: undefined }) });
		await fireEvent.click(screen.getByRole('checkbox', { name: m.m_proxy_toggle({ name: 'a' }) }));
		expect(toggle).toHaveBeenCalledWith('a', false);
		expect(screen.getByRole('checkbox', { name: m.m_proxy_toggle({ name: 'b' }) })).toBeDisabled();
		expect(screen.queryByRole('link', { name: m.m_proxy_add() })).toBeNull();
		expect(screen.getByRole('link', { name: m.overview_proxies_all() })).toHaveAttribute('href', '/engine/shoes/proxy');
	});

	// Мутации: ряд без модуля в ключе; скорость у выключенного; пустой объём без ряда; карточка не читает историю сама.
	it('shows speed and volume of the rows that have a history', async () => {
		history.mockResolvedValue({
			step: 10,
			start: 0,
			tunnels: {
				'firc:a': { rx: [1_250_000], tx: [0], rxTotal: 2048, txTotal: 1024 },
				'firc:off': { rx: [1], tx: [1], rxTotal: 1, txTotal: 1 },
				b: { rx: [1], tx: [1], rxTotal: 1, txTotal: 1 },
			},
			proxies: [],
		});
		render(ProxiesCard, { engine: 'firc', view: view([row('a'), row('b', { ms: 5 }), row('off', { on: false })]) });
		const items = screen.getAllByRole('listitem');
		await vi.waitFor(() => expect(items[0]).toHaveTextContent('↓ 1 Мбит/с ↑ 0 бит/с Всего ↓ 2 КБ ↑ 1 КБ'));
		expect(items[0].querySelector('.latency')).toBeNull();
		expect(items[1].querySelector('.rates')).toBeNull();
		expect(items[2].querySelector('.rates')).toBeNull();
	});

	// Мутации: снятый движок оставляет карточку; отказ загрузки куска всплывает ошибкой.
	it('a removed feed takes the card away, a failed load stays quiet', async () => {
		const real = FEEDS.shoes;
		FEEDS.shoes = () => Promise.reject(new Error('chunk'));
		const report = vi.fn();
		const { unmount } = render(ProxiesFeed, { name: 'shoes', report });
		await flush();
		expect(report).not.toHaveBeenCalled();
		unmount();
		expect(report.mock.calls).toEqual([[null]]);
		FEEDS.shoes = real;
	});
});
