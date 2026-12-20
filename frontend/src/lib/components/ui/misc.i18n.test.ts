import { describe, it, expect, afterEach, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { locale } from '$lib/i18n';
import ChipMultiSelect from './ChipMultiSelect.svelte';
import ConnectionsGroupBar from '../connections/ConnectionsGroupBar.svelte';
import ConnectionsTotalsBar from '../connections/ConnectionsTotalsBar.svelte';
import { defaults, emptyFilters, routeLabel } from '$lib/utils/connectionsView';
import type { ConnectionsResponse, ConntrackConnection } from '$lib/types';

afterEach(() => {
	locale.set('ru');
	localStorage.clear();
});

describe('ui / connections i18n', () => {
	it('ChipMultiSelect: плейсхолдер по умолчанию следует за языком, переданный — нет', () => {
		const { unmount } = render(ChipMultiSelect, {
			props: { values: [], options: [{ value: 'a', label: 'A' }], onchange: vi.fn() },
		});
		expect(screen.getByText('Не выбрано')).toBeTruthy();

		locale.set('en');
		flushSync();

		expect(screen.getByText('Not selected')).toBeTruthy();
		unmount();

		render(ChipMultiSelect, {
			props: { values: [], options: [], placeholder: 'Свой текст', onchange: vi.fn() },
		});
		expect(screen.getByText('Свой текст')).toBeTruthy();
	});

	it('connections: grouping, matched counts and totals switch with locale', () => {
		const data = {
			stats: { total: 10, protocols: { tcp: 10, udp: 0, icmp: 0 } },
			pagination: { total: 3, limit: 200 }, byTunnel: []
		} as unknown as ConnectionsResponse;
		render(ConnectionsGroupBar, {
			props: { filters: emptyFilters(), view: defaults(), data, filter: vi.fn(), changeView: vi.fn(), sortBy: vi.fn() },
		});
		render(ConnectionsTotalsBar, { props: { data, active: 'all', onpick: vi.fn() } });
		expect(screen.getByText('По клиенту')).toBeTruthy();
		expect(screen.getByText('Найдено 3 из 10')).toBeTruthy();
		expect(screen.getByText('Соединения')).toBeTruthy();
		locale.set('en');
		flushSync();
		expect(screen.getByText('By client')).toBeTruthy();
		expect(screen.getByText('Matched 3 of 10')).toBeTruthy();
		expect(screen.getByText('Connections')).toBeTruthy();
	});

	it('routeLabel: подпись локального маршрута берётся из словаря при вызове', () => {
		const conn = { routeClass: 'local' } as ConntrackConnection;
		expect(routeLabel(conn)).toBe('Локально');

		locale.set('en');
		expect(routeLabel(conn)).toBe('Local');
	});
});
