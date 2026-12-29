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
		render(ProxiesCard, { view: view([row('a'), row('b', { locked: true })], { toggle, add: undefined }) });
		await fireEvent.click(screen.getByRole('checkbox', { name: m.m_proxy_toggle({ name: 'a' }) }));
		expect(toggle).toHaveBeenCalledWith('a', false);
		expect(screen.getByRole('checkbox', { name: m.m_proxy_toggle({ name: 'b' }) })).toBeDisabled();
		expect(screen.queryByRole('link', { name: m.m_proxy_add() })).toBeNull();
		expect(screen.getByRole('link', { name: m.overview_proxies_all() })).toHaveAttribute('href', '/engine/shoes/proxy');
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
