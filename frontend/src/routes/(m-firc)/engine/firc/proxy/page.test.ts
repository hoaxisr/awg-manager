import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import type { FircStatus } from '$lib/modules/firc';
import { fircStatus, group, live, node, tunnel } from '$lib/modules/firc/fixtures.test-helper';

const h = vi.hoisted(() => ({ getStatus: vi.fn(), get: vi.fn(), put: vi.fn(), post: vi.fn() }));
vi.mock('$lib/modules/firc/api', async (orig) => ({
	...(await orig<typeof import('$lib/modules/firc/api')>()),
	getStatus: h.getStatus,
	v1: { get: h.get, put: h.put, post: h.post },
}));
vi.mock('$lib/api/tunnels', () => ({
	list: async () => [],
}));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

vi.mock('$app/stores', async () => {
	const { writable } = await import('svelte/store');
	return { page: writable({ url: new URL('http://localhost/engine/firc/proxy') }) };
});

import Page from './+page.svelte';

const URL_SECRET = 'https://user:pass@sub.example/feed/SECRET';
const SERVER = [tunnel('s', { description: 'Подписка', device: 'tunvless0', sources: [{ kind: 'subscription', url: URL_SECRET }] })];

async function open(status: FircStatus, tunnels = SERVER) {
	h.getStatus.mockResolvedValue(status);
	h.get.mockImplementation(async (path: string) => {
		if (path === '/tunnels') return { tunnels };
		if (path === '/tunnels/state') return { tunnels: [live('s', { nodes: [node('NL-3', 'active')] })] };
		return { groups: [group('g', { name: 'Россия', interface: 'tunvless0' })], interfaces: [] };
	});
	h.post.mockImplementation(async (path: string) =>
		path === '/tunnels/preview' ? { nodes: [{ key: 'NL-3', name: 'NL-3' }] } : {},
	);
	render(Page);
	for (let i = 0; i < 30; i++) await tick();
}
const settle = async () => {
	for (let i = 0; i < 30; i++) await tick();
};
const button = (name: string) => screen.getByRole('button', { name });
const menu = () => fireEvent.click(button(m.m_proxy_menu({ name: 'Подписка' })));
const type = (label: string, value: string) => fireEvent.input(screen.getByLabelText(label), { target: { value } });
afterEach(() => {
	cleanup();
	vi.resetAllMocks();
});

describe('страница прокси FIRC', () => {
	it('shows the proxies with their nodes and groups, never the address', async () => {
		await open(fircStatus());
		expect(screen.getByRole('article', { name: 'Подписка' })).toHaveTextContent('NL-3');
		expect(screen.getByRole('link', { name: 'Подписка' })).toHaveAttribute('href', '/engine/firc/proxy/s');
		expect(screen.getByRole('link', { name: 'Россия' })).toHaveAttribute('href', '/engine/firc/groups/g');
		expect(document.body.innerHTML).not.toContain('SECRET');
		expect(button(m.m_firc_proxy_add())).toBeEnabled();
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

	// Мутация: оставить кнопки и меню отдельной службе.
	it('only reads for a standalone service', async () => {
		await open(fircStatus({ owner: 'user' }));
		expect(screen.getByRole('article', { name: 'Подписка' })).toBeInTheDocument();
		expect(screen.queryByRole('button', { name: m.m_firc_proxy_add() })).toBeNull();
		expect(screen.queryByRole('button', { name: m.m_proxy_menu({ name: 'Подписка' }) })).toBeNull();
		expect(screen.getByRole('checkbox', { name: m.m_proxy_toggle({ name: 'Подписка' }) })).toBeDisabled();
	});

	// Мутация: перезапускать из меню сразу.
	it('restarts a proxy only after consent', async () => {
		await open(fircStatus());
		await menu();
		await fireEvent.click(screen.getByRole('menuitem', { name: m.m_proxy_restart() }));
		expect(screen.getByRole('dialog', { name: m.m_firc_restart_title() })).toHaveTextContent(m.m_firc_restart_text());
		expect(h.post).not.toHaveBeenCalledWith('/tunnels/s/restart');
		await fireEvent.click(button(m.m_proxy_restart()));
		await settle();
		expect(h.post).toHaveBeenCalledWith('/tunnels/s/restart');
	});

	// Мутации: удалять без вопроса; не называть группы.
	it('asks before removing and names the groups that use it', async () => {
		await open(fircStatus());
		await menu();
		await fireEvent.click(screen.getByRole('menuitem', { name: m.common_delete() }));
		expect(screen.getByText(m.m_firc_proxy_delete_used({ groups: 'Россия' }))).toBeInTheDocument();
		expect(h.put).not.toHaveBeenCalled();
		await fireEvent.click(screen.getAllByRole('button', { name: m.common_delete() }).at(-1)!);
		await settle();
		expect(h.put).toHaveBeenCalledExactlyOnceWith('/tunnels', { tunnels: [] });
	});

	// Мутации: закрыть окно на отказе; пустить адрес в текст отказа.
	it('adds a proxy; a refusal stays in the window without the address', async () => {
		await open(fircStatus(), []);
		expect(screen.getByText(m.m_firc_proxy_none())).toBeInTheDocument();
		await fireEvent.click(button(m.m_firc_proxy_add()));
		await type(m.m_proxy_name(), 'Моя');
		await type(m.m_proxy_url(), URL_SECRET);
		h.put.mockRejectedValueOnce(new ApiError('firc.daemon', `bad ${URL_SECRET}`, 400));
		await fireEvent.click(button(m.common_add()));
		await settle();
		expect(screen.getByRole('alert')).toHaveTextContent(m.m_firc_error_daemon());
		expect(screen.getByRole('alert')).not.toHaveTextContent('SECRET');
		expect(screen.getByLabelText(m.m_proxy_url())).toHaveValue(URL_SECRET);
		await fireEvent.click(button(m.common_add()));
		await settle();
		expect(screen.queryByLabelText(m.m_proxy_url())).toBeNull();
		expect(h.put.mock.calls[1][1].tunnels[0]).toMatchObject({ description: 'Моя', device: 'tunvless0' });
	});

	it('adds a serverless bypass at once, and none past the limit', async () => {
		await open(fircStatus(), []);
		await fireEvent.click(button(m.m_firc_desync_add()));
		await settle();
		expect(h.put.mock.calls[0][1].tunnels).toMatchObject([{ description: m.m_firc_desync_name(), desync: true }]);
		cleanup();
		await open(fircStatus(), Array.from({ length: 16 }, (_, i) => tunnel(`t${i}`)));
		expect(button(m.m_firc_desync_add())).toBeDisabled();
		expect(button(m.m_firc_proxy_add())).toBeDisabled();
	});

	// Мутации: сбросить память без вопроса; не тому туннелю; ссылка на страницу обхода, которой нет.
	it('checks nodes at once, clears a bypass only after a question', async () => {
		await open(fircStatus(), [...SERVER, tunnel('b', { description: 'Обход', desync: true })]);
		expect(screen.getByRole('link', { name: 'Обход' })).toHaveAttribute('href', '/engine/firc/proxy/b');
		await fireEvent.click(button(m.m_proxy_probe_all()));
		await settle();
		expect(h.post).toHaveBeenCalledWith('/tunnels/probe', { id: 's', keys: undefined });
		await fireEvent.click(button(m.m_firc_search_again()));
		expect(h.post).not.toHaveBeenCalledWith('/tunnels/b/desync/clear');
		await fireEvent.click(screen.getAllByRole('button', { name: m.m_firc_search_again() }).at(-1)!);
		await settle();
		expect(h.post).toHaveBeenCalledWith('/tunnels/b/desync/clear');
	});

	it('offers no actions to a standalone service and to a disabled proxy', async () => {
		await open(fircStatus({ owner: 'user' }));
		expect(screen.queryByRole('button', { name: m.m_proxy_probe_all() })).toBeNull();
		cleanup();
		await open(fircStatus(), [{ ...SERVER[0], enable: false }]);
		expect(screen.queryByRole('button', { name: m.m_proxy_probe_all() })).toBeNull();
		expect(screen.getByRole('article', { name: 'Подписка' })).toHaveTextContent(m.tunnel_state_off());
		expect(screen.getByRole('article', { name: 'Подписка' })).not.toHaveTextContent('NL-3');
	});

	// Мутация: окно замера не открыть или дать узлы другого туннеля.
	it('opens the speed window with the nodes of that proxy', async () => {
		await open(fircStatus());
		h.get.mockImplementation(async () => ({ iperf3: true }));
		await fireEvent.click(button(m.m_proxy_measure()));
		await settle();
		expect(screen.getByRole('dialog')).toHaveTextContent('NL-3');
	});
});
