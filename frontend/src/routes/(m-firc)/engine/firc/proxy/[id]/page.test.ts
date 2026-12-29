import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';
import { m } from '$lib/i18n';
import { fircStatus, flush, group, live, node, tunnel } from '$lib/modules/firc/fixtures.test-helper';

const h = vi.hoisted(() => ({ getStatus: vi.fn(), get: vi.fn(), put: vi.fn(), post: vi.fn(), id: 's' }));
vi.mock('$lib/modules/firc/api', async (orig) =>
	(await import('$lib/modules/firc/fixtures.test-helper')).mockApi(orig, h),
);
vi.mock('$lib/api/tunnels', () => ({ list: async () => [] }));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable<unknown>(null, (set) => set({ params: { id: h.id }, url: new URL('http://localhost/') })) };
});

import Page from './+page.svelte';

const SERVER = tunnel('s', {
	description: 'Подписка',
	sources: [{ id: 'a', kind: 'subscription', name: 'S', url: 'https://user:pass@sub.example/SECRET' }],
});
let server = SERVER;

async function open(id = 's', tunnels = [server, tunnel('b', { desync: true })]) {
	h.id = id;
	h.getStatus.mockResolvedValue(fircStatus());
	h.get.mockImplementation(async (path: string) => {
		if (path === '/tunnels') return { tunnels };
		if (path === '/tunnels/state') return { tunnels: [live('s', { nodes: [node('NL-1', 'active'), node('DE-1', 'reserve')] })] };
		if (path === '/tunnels/b/desync') return { keys: [] };
		return { groups: [], interfaces: [] };
	});
	h.post.mockImplementation(async (path: string) => (path === '/tunnels/preview' ? { nodes: [] } : { nodes: [] }));
	render(Page);
	await flush();
}
const button = (name: string) => screen.getByRole('button', { name });
const press = async (name: string) => {
	await fireEvent.click(button(name));
	await flush();
};
const nodeSwitch = () => screen.getByRole('checkbox', { name: m.m_proxy_node_toggle({ name: 'NL-1' }) });
afterEach(() => {
	cleanup();
	vi.resetAllMocks();
	server = SERVER;
});

describe('страница прокси с узлами', () => {
	// Мутации: показать адрес подписки; обход показать узлами.
	it('shows sources and nodes, never the address; a bypass gets its own view', async () => {
		await open();
		expect(document.body).toHaveTextContent('sub.example');
		expect(document.body).toHaveTextContent('NL-1');
		expect(document.body.innerHTML).not.toContain('SECRET');
		cleanup();
		await open('b');
		expect(screen.getByRole('checkbox', { name: m.m_firc_desync_toggle() })).toBeInTheDocument();
		expect(document.body).not.toHaveTextContent('NL-1');
		cleanup();
		await open('нет');
		expect(screen.getByText(m.m_firc_proxy_missing())).toBeInTheDocument();
	});

	// Мутации: писать без вопроса узел, по которому идёт трафик; терять остальные туннели.
	it('asks before turning off the node that carries traffic, then writes only exclude', async () => {
		await open();
		await fireEvent.click(nodeSwitch());
		await flush();
		expect(h.put).not.toHaveBeenCalled();
		await press(m.m_proxy_node_off());
		const [, body] = h.put.mock.calls[0];
		expect(body.tunnels[0]).toEqual({ ...SERVER, exclude: ['NL-1'] });
		expect(body.tunnels).toHaveLength(2);
	});

	// Мутации: сохранить без согласия на перезапуск; не взять свежий набор.
	it('saves a restarting edit only after consent, on top of a fresh read', async () => {
		await open();
		await fireEvent.click(screen.getByText(m.m_firc_select_latency()));
		await press(m.common_save());
		expect(h.put).not.toHaveBeenCalled();
		// Пока окно открыто, в другой вкладке переименовали: запись не должна это стереть.
		server = { ...SERVER, description: 'из другой вкладки' };
		h.get.mockImplementation(async (path: string) => (path === '/tunnels' ? { tunnels: [server] } : { tunnels: [], groups: [], interfaces: [] }));
		await press(m.m_proxy_restart());
		const [, body] = h.put.mock.calls[0];
		expect(body.tunnels[0]).toMatchObject({ select: 'latency', failback: false, description: 'из другой вкладки' });
	});

	// Мутации: проверить не тот узел или не тот туннель.
	it('checks all nodes at once', async () => {
		await open();
		await press(m.m_proxy_probe_all());
		expect(h.post).toHaveBeenCalledWith('/tunnels/probe', { id: 's', keys: undefined });
	});

	// Мутации: удалить без вопроса; записать сразу, а не в черновик.
	it('removes a source into the draft after a question', async () => {
		await open();
		await press(m.m_proxy_menu({ name: 'sub.example' }));
		await fireEvent.click(screen.getByRole('menuitem', { name: m.common_delete() }));
		await flush();
		await fireEvent.click(screen.getAllByRole('button', { name: m.common_delete() }).at(-1)!);
		await flush();
		expect(screen.getByText(m.m_proxy_no_sources())).toBeInTheDocument();
		expect(h.put).not.toHaveBeenCalled();
	});

	// Мутация: окно замера открыть не на том узле.
	it('opens the speed window on the chosen node', async () => {
		await open();
		h.get.mockImplementation(async () => ({ iperf3: true }));
		await press(m.m_proxy_menu({ name: 'DE-1' }));
		await fireEvent.click(screen.getByRole('menuitem', { name: m.m_proxy_measure() }));
		await flush();
		expect(screen.getByRole('dialog')).toHaveTextContent('DE-1');
		expect(screen.getByRole('dialog')).not.toHaveTextContent('NL-1');
	});

	// Мутации: в таблице или в предпросмотре дать только слова fircd или потерять их; показать адрес из причины.
	it('words a skipped node in the table and in the preview', async () => {
		await open();
		const skipReason = 'unsupported transport http://h/SECRET';
		h.post.mockImplementation(async () => ({ nodes: [{ key: 'x', name: 'FR-1', skipReason }] }));
		cleanup();
		h.get.mockImplementation(async (path: string) => {
			if (path === '/tunnels') return { tunnels: [server] };
			if (path === '/tunnels/state') return { tunnels: [live('s', { nodes: [node('FR-1', 'skipped', { skipReason })] })] };
			return { groups: [], interfaces: [] };
		});
		render(Page);
		await flush();
		expect(screen.getByText(m.m_firc_skip_other())).toBeInTheDocument();
		expect(screen.getByText('unsupported transport …')).toBeInTheDocument();
		await press('sub.example');
		await press(m.m_firc_preview());
		const row = screen.getByRole('dialog').querySelector('li')!;
		expect(row).toHaveTextContent(`FR-1 — ${m.m_firc_skip_other()}`);
		expect(row).toHaveTextContent('unsupported transport …');
		expect(document.body.innerHTML).not.toContain('SECRET');
	});

	// Мутации: выключить последний узел молча; выключить занятый группами без вопроса.
	it('asks before leaving no nodes and before cutting the groups off', async () => {
		await open();
		h.get.mockImplementation(async (path: string) => {
			if (path === '/tunnels') return { tunnels: [{ ...SERVER, exclude: ['DE-1'] }] };
			if (path === '/tunnels/state') return { tunnels: [live('s', { nodes: [node('NL-1', 'reserve'), node('DE-1', 'excluded')] })] };
			return { groups: [group('g', { name: 'Россия', interface: SERVER.device })], interfaces: [] };
		});
		cleanup();
		render(Page);
		await flush();
		await fireEvent.click(nodeSwitch());
		await flush();
		expect(screen.getByRole('dialog')).toHaveTextContent(m.m_proxy_node_last_text());
		await press(m.common_cancel());
		await fireEvent.click(screen.getByRole('checkbox', { name: m.m_proxy_toggle({ name: 'Подписка' }) }));
		await flush();
		expect(screen.getByRole('dialog')).toHaveTextContent(m.m_firc_proxy_off_used({ groups: 'Россия' }));
		expect(h.put).not.toHaveBeenCalled();
	});

	// Мутация: окно портов писать поверх чужой правки молча.
	it('shows a conflict when the ports changed while the window was open', async () => {
		await open();
		await press(m.m_firc_ports());
		await fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: m.common_add() }));
		h.get.mockImplementation(async (path: string) =>
			path === '/tunnels' ? { tunnels: [{ ...SERVER, inbounds: [{ listen: 'br0', port: 9000, node: '*' }] }] } : { tunnels: [], groups: [], interfaces: [] },
		);
		invalidateResource('firc.data', 'tunnels');
		await new Promise((done) => setTimeout(done, LISTENER_COALESCE_MS + 20));
		await flush();
		await press(m.common_done());
		expect(screen.getByRole('button', { name: m.common_save() })).toBeDisabled();
	});

	// Мутации: отдельной службе дать «Проверить все»; выключенному — проверку; «не принято» обновление проглотить.
	it('offers nothing that would be refused, and says when a refresh was not taken', async () => {
		await open();
		h.post.mockResolvedValue({ queued: false });
		await press(m.m_proxy_menu({ name: 'sub.example' }));
		await fireEvent.click(screen.getByRole('menuitem', { name: m.m_proxy_refresh() }));
		await flush();
		expect(screen.getByText(m.m_firc_not_queued())).toBeInTheDocument();
		cleanup();
		server = { ...SERVER, enable: false };
		await open();
		expect(button(m.m_proxy_probe_all())).toBeDisabled();
		cleanup();
		server = SERVER;
		h.getStatus.mockResolvedValue(fircStatus({ owner: 'user', running: false }));
		render(Page);
		await flush();
		expect(screen.queryByRole('button', { name: m.m_proxy_probe_all() })).toBeNull();
		expect(screen.queryByRole('button', { name: m.m_proxy_menu({ name: 'NL-1' }) })).toBeNull();
	});
});
