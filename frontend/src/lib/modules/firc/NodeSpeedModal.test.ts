import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { invalidateResource } from '$lib/stores/storeRegistry';
import { tunnel } from './fixtures.test-helper';

const h = vi.hoisted(() => ({ get: vi.fn(), post: vi.fn(), del: vi.fn() }));
vi.mock('./api', () => ({ v1: h }));

import NodeSpeedModal from './NodeSpeedModal.svelte';

const show = () =>
	render(NodeSpeedModal, {
		tunnel: tunnel('t'),
		nodes: [
			{ key: 'a', name: 'NL-1' },
			{ key: 'b', name: 'DE-1' },
		],
		onclose: vi.fn(),
	});
afterEach(() => {
	cleanup();
	vi.resetAllMocks();
});

beforeEach(() => void h.del.mockResolvedValue({}));

describe('окно замера узла', () => {
	// Мутации: не предупредить об iperf3; оставить «Начать» без него.
	it('says what to install without iperf3', async () => {
		h.get.mockResolvedValue({ iperf3: false });
		show();
		await waitFor(() => expect(screen.getByText(/opkg install iperf3/)).toBeInTheDocument());
		expect(screen.queryByRole('button', { name: m.tunnel_speed_start() })).toBeNull();
	});

	// Мутации: мерить не выбранный узел; не показать этап или «Остановить»; не чистить адрес в причине.
	it('measures the chosen node and names the phase', async () => {
		h.get.mockResolvedValue({ iperf3: true });
		h.post.mockResolvedValue({ iperf3: true, running: { tunnel: 't', key: 'b', phase: 'upload' } });
		show();
		await waitFor(() => screen.getByRole('button', { name: m.tunnel_speed_start() }));
		await fireEvent.click(screen.getByRole('button', { name: new RegExp(m.m_proxy_node()) }));
		await fireEvent.click(screen.getByRole('option', { name: 'DE-1' }));
		await fireEvent.click(screen.getByRole('button', { name: m.tunnel_speed_start() }));
		expect(h.post).toHaveBeenCalledWith('/tunnels/speedtest', { id: 't', key: 'b' });
		await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent(m.tunnel_speed_upload()));
		await fireEvent.click(screen.getByRole('button', { name: m.tunnel_speed_stop() }));
		expect(h.del).toHaveBeenCalledWith('/tunnels/speedtest');
	});

	it('shows a refusal without addresses', async () => {
		h.get.mockResolvedValue({ iperf3: true });
		h.post.mockRejectedValue(new Error('no http://h/secret'));
		show();
		await waitFor(() => screen.getByRole('button', { name: m.tunnel_speed_start() }));
		await fireEvent.click(screen.getByRole('button', { name: m.tunnel_speed_start() }));
		await waitFor(() => expect(screen.getByRole('alert')).toBeInTheDocument());
		expect(document.body.innerHTML).not.toContain('secret');
	});

	// Мутация: показать причину замера вместе с адресом.
	it('shows why a direction failed, without addresses', async () => {
		h.get.mockResolvedValue({ iperf3: true });
		h.post.mockImplementation(async (path: string) =>
			path === '/tunnels/preview'
				? { nodes: [{ key: 'a', name: 'NL-1', speed: { down: null, up: 3, downWhy: 'no http://h/secret' } }] }
				: { iperf3: true },
		);
		show();
		await waitFor(() => screen.getByRole('button', { name: m.tunnel_speed_start() }));
		await fireEvent.click(screen.getByRole('button', { name: m.tunnel_speed_start() }));
		await waitFor(() => expect(screen.getByRole('button', { name: m.tunnel_speed_stop() })).toBeInTheDocument());
		invalidateResource('firc.data', 'speedtest');
		await waitFor(() => expect(document.body).toHaveTextContent('no …'));
		expect(document.body.innerHTML).not.toContain('secret');
	});
});
