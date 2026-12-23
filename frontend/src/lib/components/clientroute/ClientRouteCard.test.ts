import { afterEach, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import type { ClientRoute } from '$lib/types';
import ClientRouteCard from './ClientRouteCard.svelte';

vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
afterEach(cleanup);

it('переключатель показывает сохранённое: до ответа роутера и после отказа он не сдвигается', async () => {
	const ontoggle = vi.fn();
	const route = { id: 'r1', clientIp: '192.168.1.5', clientHostname: 'nas', tunnelId: 't1', fallback: 'drop', enabled: true } as ClientRoute;
	render(ClientRouteCard, { props: { route, tunnelName: 'NL', ontoggle, onedit: () => {}, ondelete: () => {} } });
	const toggle = screen.getAllByRole<HTMLInputElement>('checkbox')[0];
	await fireEvent.click(toggle);
	expect(ontoggle).toHaveBeenCalledExactlyOnceWith(false);
	expect(toggle.checked).toBe(true);
});
