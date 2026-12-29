import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { m } from '$lib/i18n';
import { flush } from '$lib/test-utils/flush';
import { tunnel } from './fixtures.test-helper';
import type { TunnelConfig, TunnelInbound } from './tunnelTypes';

const h = vi.hoisted(() => ({ get: vi.fn(), post: vi.fn() }));
vi.mock('./api', async (orig) => ({ ...(await orig<typeof import('./api')>()), v1: { get: h.get, post: h.post } }));

import PortsDrawer from './PortsDrawer.svelte';
import SelectCard from './SelectCard.svelte';
import TuneDrawer from './TuneDrawer.svelte';
import TunnelSourceDrawer from './TunnelSourceDrawer.svelte';

const ctx = { interfaces: [{ id: 'br0', name: 'Домашняя', role: 'lan' as const }], tunnels: [], states: [], coreTunnels: [] };
const press = async (name: string) => {
	await fireEvent.click(screen.getByRole('button', { name }));
	await flush();
};
const type = (label: string, value: string) => fireEvent.input(screen.getByLabelText(label), { target: { value } });

beforeEach(() => {
	h.get.mockResolvedValue({ headers: [{ name: 'User-Agent', value: 'firc/0.11' }] });
});
afterEach(() => {
	cleanup();
	vi.resetAllMocks();
});

describe('окно портов', () => {
	const open = (inbounds: TunnelInbound[], others: TunnelConfig[] = []) => {
		const ondone = vi.fn();
		render(PortsDrawer, { inbounds, nodes: [], ctx, others, ondone, onclose: () => {} });
		return ondone;
	};

	// Мутации: номер искать только у себя; адрес вместо сети; отдать правку без изменений.
	it('takes a port no proxy holds on a home network, and reports only a change', async () => {
		const ondone = open([], [tunnel('b', { inbounds: [{ listen: 'br0', port: 1080, node: '*' }] })]);
		await press(m.common_add());
		await press(m.common_done());
		expect(ondone).toHaveBeenCalledWith([{ listen: 'br0', port: 1081, node: '*' }]);
		cleanup();
		const same = open([{ listen: 'br0', port: 1080, node: '*' }]);
		await press(m.common_done());
		expect(same).not.toHaveBeenCalled();
	});

	// Мутации: показать пароль текстом; дать браузеру вписать логин панели; все «Удалить» одинаковые.
	it('never puts the password into text and keeps the browser out', () => {
		open([{ listen: 'br0', port: 1080, node: '*', user: 'u', password: 'SECRET' }]);
		const password = screen.getByLabelText(m.m_firc_port_password());
		expect(password).toHaveAttribute('type', 'password');
		expect(password).toHaveAttribute('autocomplete', 'new-password');
		expect(screen.getByLabelText(m.m_firc_port_user())).toHaveAttribute('autocomplete', 'off');
		expect(document.body.textContent).not.toContain('SECRET');
		expect(screen.getByRole('group', { name: m.m_firc_port_n({ n: 1 }) })).toBeInTheDocument();
		expect(screen.getByRole('button', { name: m.m_firc_port_delete({ n: 1 }) })).toBeInTheDocument();
	});
});

describe('окно источника', () => {
	const A = { id: 'a', kind: 'link' as const, link: 'vless://x@a.example:1' };
	const B = { id: 'b', kind: 'link' as const, link: 'vless://x@b.example:1' };
	const SUB = { id: 's', kind: 'subscription' as const, name: 'S', url: 'https://sub.example/k', interval: 3600 };
	const base = tunnel('t', { sources: [A, B], filter: 'старое' });

	const open = async (t: TunnelConfig, index: number | null) => {
		const onedit = vi.fn();
		const view = render(TunnelSourceDrawer, { tunnel: t, index, tunnels: [t], ctx, onedit, onclose: () => {} });
		await flush();
		return { onedit, view };
	};

	// Мутации: искать источник по месту; класть в черновик нетронутые отбор и порядок.
	it('edits the source by its id and passes only what was touched', async () => {
		const { onedit, view } = await open(base, 1);
		const C = { ...A, id: 'c', link: 'vless://x@c.example:1' };
		await view.rerender({ tunnel: { ...base, sources: [B, C], filter: 'чужое' } });
		await type(m.m_proxy_link_one(), 'vless://x@new.example:1');
		await press(m.common_done());
		expect(onedit).toHaveBeenCalledWith({ sources: [{ ...B, link: 'vless://x@new.example:1' }, C] });
	});

	// Мутация: принять две строки в поле одной ссылки.
	it('takes one link when editing a link', async () => {
		const { onedit } = await open(base, 0);
		await type(m.m_proxy_link_one(), 'vless://x@a.example:1\nvless://x@b.example:1');
		await press(m.common_done());
		expect(onedit).not.toHaveBeenCalled();
		expect(screen.getByText(m.m_firc_proxy_bad_link())).toBeInTheDocument();
	});

	// Мутации: молчать о нескачанной подписке; не показать штатные заголовки.
	it('says that a new list appears after saving and shows the standard headers', async () => {
		h.post.mockResolvedValue({ nodes: [], subscriptions: [{ name: 'S', cached: false }] });
		await open(tunnel('t', { sources: [SUB] }), 0);
		expect(screen.getByText('User-Agent: firc/0.11')).toBeInTheDocument();
		await press(m.m_firc_preview());
		expect(screen.getByText(m.m_firc_preview_unfetched())).toBeInTheDocument();
		expect(screen.queryByText(m.m_firc_preview_count({ count: 0, total: 0 }))).toBeNull();
	});

	// Мутации: считать узлы сверх предела рабочими; не обрезать порядок до 1024.
	it('counts out the nodes over the limit and keeps the order within it', async () => {
		const nodes = Array.from({ length: 1030 }, (_, i) => ({ key: `k${i}`, name: `n${i}`, overCap: i >= 256 }));
		h.post.mockResolvedValue({ nodes, subscriptions: [{ name: 'S', cached: true }] });
		const { onedit } = await open(tunnel('t', { sources: [SUB] }), 0);
		await press(m.m_firc_preview());
		expect(screen.getByText(m.m_firc_preview_count({ count: 256, total: 1030 }))).toBeInTheDocument();
		await press(m.m_firc_node_down({ name: 'n0' }));
		expect(document.activeElement).toHaveAttribute('aria-label', m.m_firc_node_down({ name: 'n0' }));
		await press(m.common_done());
		expect(onedit.mock.calls[0][0].order).toHaveLength(1024);
		expect(onedit.mock.calls[0][0]).not.toHaveProperty('sources');
	}, 30_000);
});

describe('поля страницы', () => {
	// Мутация: сравнивать только имя поля — подсветится чужое «период».
	it('marks the field fircd named by its whole path', () => {
		const t = tunnel('t', { bandwidth: { url: 'u' } });
		render(TuneDrawer, { tunnel: t, refused: 'bandwidth.interval', onedit: () => {}, onclose: () => {} });
		expect(screen.getByLabelText(m.m_firc_tune_speed_interval())).toHaveAttribute('aria-invalid', 'true');
		expect(screen.getByLabelText(m.m_firc_tune_interval())).not.toHaveAttribute('aria-invalid', 'true');
	});

	// Мутации: подставить 1 в стёртое поле; не сказать, что пустой порог — 50.
	it('keeps an erased number empty and names the default speed', async () => {
		let t = tunnel('t', { select: 'latency', active: 3, bandwidth: { url: 'u', strategy: 'qualify' } });
		const view = render(SelectCard, {
			tunnel: t,
			base: t,
			onedit: (change: Partial<TunnelConfig>) => void view.rerender({ tunnel: (t = { ...t, ...change }) }),
			ontune: () => {},
		});
		await type(m.m_firc_active(), '');
		await flush();
		expect(screen.getByLabelText(m.m_firc_active())).toHaveValue('');
		expect(screen.getByText(m.m_firc_slow_min_default({ mbps: 50 }))).toBeInTheDocument();
	});

	// Мутация: показать код вместо слов.
	it('words why the kernel path is off', () => {
		render(TuneDrawer, { tunnel: tunnel('t'), tcpOff: 'kernel', onedit: () => {}, onclose: () => {} });
		expect(screen.getByText(m.m_firc_tune_tcp_off({ why: m.m_firc_tcp_off_kernel() }))).toBeInTheDocument();
	});
});
