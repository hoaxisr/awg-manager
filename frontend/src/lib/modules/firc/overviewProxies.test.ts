// Прокси FIRC для «Обзора»: запросы — подменой, сторы настоящие.
import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import type { OverviewProxies } from '$lib/components/routing/proxy/overview';
import { m } from '$lib/i18n';
import { flush } from '$lib/test-utils/flush';
import type { FircStatus } from './api';
import { fircStatus, group, live, node, tunnel } from './fixtures.test-helper';

const h = vi.hoisted(() => ({ getStatus: vi.fn(), get: vi.fn(), put: vi.fn(), post: vi.fn() }));
vi.mock('./api', async (orig) => ({
	...(await orig<typeof import('./api')>()),
	getStatus: h.getStatus,
	v1: { get: h.get, put: h.put, post: h.post },
}));

import Feed from './OverviewProxies.svelte';

const SERVER = [
	tunnel('s', { description: 'Подписка', device: 'tunvless0', sources: [{ kind: 'subscription', url: 'https://u:p@sub.example/SECRET' }] }),
	tunnel('d', { description: m.m_firc_desync_name(), device: 'tunvless1', desync: true }),
];

async function open(status: FircStatus, tunnels = SERVER, states = [live('s', { nodes: [node('🇳🇱 NL-3', 'active'), node('DE-1', 'reserve')] })]) {
	h.getStatus.mockResolvedValue(status);
	h.get.mockImplementation(async (path: string) => {
		if (path === '/tunnels') return { tunnels };
		if (path === '/tunnels/state') return { tunnels: states };
		return { groups: [group('g', { name: 'Россия', interface: 'tunvless0' })] };
	});
	h.put.mockResolvedValue({});
	const report = vi.fn<(view: OverviewProxies | null) => void>();
	render(Feed, { report });
	for (let i = 0; i < 4; i++) await flush();
	return { report, last: () => report.mock.calls.at(-1)![0] };
}

afterEach(() => {
	cleanup();
	vi.resetAllMocks();
});

describe('прокси FIRC на «Обзоре»', () => {
	// Мутации: узел или задержка не те; у обхода без сервера узел; лишние запросы (предпросмотр).
	it('a proxy with nodes and the desync one', async () => {
		const { last } = await open(fircStatus());
		const [sub, desync] = last()!.rows;
		expect(sub).toMatchObject({ name: 'Подписка', href: '/engine/firc/proxy/s', via: 'NL-3', on: true, locked: false });
		expect(desync).toMatchObject({ meta: m.m_firc_desync_note(), via: undefined, ms: undefined });
		cleanup();
		const one = await open(fircStatus(), [SERVER[0]], [live('s', { nodes: [node('NL-3', 'active')] })]);
		expect(one.last()!.rows[0].via).toBeUndefined();
		cleanup();
		// Даже если `fircd` назовёт узлы у обхода без сервера.
		const odd = await open(fircStatus(), [SERVER[1]], [live('d', { nodes: [node('a', 'active'), node('b', 'active')] })]);
		expect(odd.last()!.rows[0].via).toBeUndefined();
		expect(h.post).not.toHaveBeenCalled();
		expect(JSON.stringify(last())).not.toContain('SECRET');
		expect(last()!.add).toBe('/engine/firc/proxy?add');
	});

	it('a dead proxy says so', async () => {
		const { last } = await open(fircStatus(), [SERVER[0]], [live('s', { status: 'no_node', nodes: [node('NL-3', 'down')] })]);
		expect(last()!.rows[0]).toMatchObject({ silent: true, via: undefined, badge: { state: 'err' } });
	});

	// Мутации: карточка при выключенной маршрутизации или пустом списке; у отдельной службы — выключатель пишет.
	it('reports nothing when off or empty, and locks a standalone service', async () => {
		expect((await open(fircStatus({ running: false }))).last()).toBeNull();
		cleanup();
		expect((await open(fircStatus(), [])).last()).toBeNull();
		cleanup();
		const own = await open(fircStatus({ owner: 'user' }));
		expect(own.last()!.rows.every((r) => r.locked)).toBe(true);
		expect(own.last()!.add).toBeUndefined();
	});

	// Мутация: выключить занятый группой без вопроса.
	it('asks before switching off a proxy that groups use', async () => {
		const { last } = await open(fircStatus());
		last()!.toggle('s', false);
		await flush();
		expect(h.put).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('button', { name: m.m_firc_proxy_off_do() }));
		await flush();
		expect(h.put).toHaveBeenCalledWith('/tunnels', { tunnels: [expect.objectContaining({ id: 's', enable: false }), expect.objectContaining({ id: 'd' })] });
	});
});
