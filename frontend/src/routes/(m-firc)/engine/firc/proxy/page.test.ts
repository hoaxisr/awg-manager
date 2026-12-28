import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { m } from '$lib/i18n';
import type { FircStatus } from '$lib/modules/firc';
import { fircStatus } from '$lib/modules/firc/fixtures.test-helper';

const h = vi.hoisted(() => ({ getStatus: vi.fn(), get: vi.fn() }));
vi.mock('$lib/modules/firc/api', async (orig) => ({
	...(await orig<typeof import('$lib/modules/firc/api')>()),
	getStatus: h.getStatus,
	v1: { get: h.get },
}));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

vi.mock('$app/stores', async () => {
	const { writable } = await import('svelte/store');
	return { page: writable({ url: new URL('http://localhost/engine/firc/proxy') }) };
});

import Page from './+page.svelte';

async function open(status: FircStatus) {
	h.getStatus.mockResolvedValue(status);
	h.get.mockResolvedValue({});
	render(Page);
	for (let i = 0; i < 30; i++) await tick();
}
afterEach(() => {
	cleanup();
	vi.resetAllMocks();
});

describe('страница прокси FIRC', () => {
	it('has no switch of its own', async () => {
		await open(fircStatus());
		expect(screen.queryByRole('checkbox')).toBeNull();
		expect(screen.queryByText(m.m_firc_proxy_off())).toBeNull();
	});

	// Мутация: не говорить о выключенной маршрутизации.
	it('says that routing is off', async () => {
		await open(fircStatus({ running: false }));
		expect(screen.getByText(m.m_firc_proxy_off())).toBeInTheDocument();
		expect(screen.getByRole('link', { name: m.m_firc_to_routing() })).toHaveAttribute('href', '/engine/firc');
	});

	it('shows the running operation', async () => {
		await open(fircStatus({ running: false, op: { busy: true, action: 'restart' } }));
		expect(screen.getByRole('status')).toHaveTextContent(m.m_firc_op_restart());
		expect(screen.queryByText(m.m_firc_proxy_off())).toBeNull();
	});

	it('standalone service and no package look as on the routing page', async () => {
		await open(fircStatus({ owner: 'user' }));
		expect(screen.getByText(m.m_firc_own_title())).toBeInTheDocument();
		cleanup();
		await open(fircStatus({ state: 'absent', version: undefined }));
		expect(screen.getByText(m.m_firc_absent_title())).toBeInTheDocument();
	});
});
