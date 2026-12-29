import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import NodeLine from './NodeLine.svelte';
import ReserveLine from './ReserveLine.svelte';

afterEach(cleanup);

describe('строки узлов карточки', () => {
	// Мутации: флаг из имени показать дважды; без замера нарисовать ноль или пустую полосу.
	it('shows the flag once and no speed without a measurement', () => {
		render(NodeLine, { name: '🇳🇱 Амстердам', fastest: 100 });
		expect(screen.getByRole('img', { name: 'Нидерланды' })).toBeInTheDocument();
		expect(document.querySelector('.name')!.textContent).toBe('Амстердам');
		expect(document.querySelector('.track')).toBeNull();
		expect(screen.queryByText(m.m_proxy_mbps({ mbps: '0' }))).toBeNull();
		cleanup();
		render(NodeLine, { name: 'NL-3', mbps: 50, fastest: 100 });
		expect(screen.getByText(m.m_proxy_mbps({ mbps: '50' }))).toBeInTheDocument();
	});

	// Мутации: повторять страны; больше пяти флагов; «+N» по узлам, а не по странам; читать флаги по одному.
	it('counts spare nodes and shows five countries with one name for them', () => {
		const names = ['NL-1', 'NL-2', 'DE-1', 'FR-1', 'FI-1', 'SE-1', 'PL-1', 'IT-1', 'no country'];
		render(ReserveLine, { names });
		expect(screen.getByText(m.m_proxy_reserve({ count: 9 }))).toBeInTheDocument();
		const flags = screen.getByRole('img');
		expect([...flags.textContent!.trim()]).toHaveLength(10);
		expect(flags).toHaveAccessibleName(
			m.m_proxy_reserve_countries({ countries: 'Нидерланды, Германия, Франция, Финляндия, Швеция, Польша, Италия' }),
		);
		expect(screen.getByText('+2')).toHaveAttribute('aria-hidden', 'true');
		cleanup();
		render(ReserveLine, { names: ['x'] });
		expect(screen.queryByRole('img')).toBeNull();
	});
});
