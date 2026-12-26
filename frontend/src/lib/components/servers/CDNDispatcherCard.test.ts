import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { CDNDispatcherConfig } from '$lib/types';
import { notifications } from '$lib/stores/notifications';
import CDNDispatcherCard from './CDNDispatcherCard.svelte';

const { getDispatcherConfig, updateDispatcherConfig } = vi.hoisted(() => ({
	getDispatcherConfig: vi.fn<() => Promise<CDNDispatcherConfig>>(),
	updateDispatcherConfig: vi.fn<(cfg: CDNDispatcherConfig) => Promise<CDNDispatcherConfig>>(),
}));

vi.mock('$lib/api/client', () => ({
	api: {
		getDispatcherConfig,
		updateDispatcherConfig,
	},
}));

vi.mock('$lib/stores/notifications', () => ({
	notifications: { success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() },
}));

describe('CDNDispatcherCard', () => {
	beforeEach(() => {
		vi.clearAllMocks();
	});

	afterEach(() => {
		cleanup();
	});

	it('renders stopped muted badge and closed-port hint when dispatcher is not running', async () => {
		getDispatcherConfig.mockResolvedValueOnce({
			enabled: false,
			running: false,
			listen_addr: ':9009',
			xray_target: 'http://127.0.0.1:9008',
			tg_target: 'http://127.0.0.1:8085',
			routes: [],
			default_action: 'reject',
		});
		const onStatusChange = vi.fn<(running: boolean) => void>();

		render(CDNDispatcherCard, { props: { onStatusChange } });

		const badge = await screen.findByTestId('dispatcher-status-badge');
		expect(badge).toHaveClass('badge-muted');
		expect(badge).not.toHaveClass('badge-success');
		expect(badge).toHaveTextContent(m.servers_dispatcher_status_stopped({ port: '9009' }));

		expect(screen.getByTestId('dispatcher-status-note')).toHaveTextContent(
			m.servers_dispatcher_stopped_hint({ port: '9009' }),
		);
		await waitFor(() => expect(onStatusChange).toHaveBeenCalledWith(false));
	});

	it('renders green active badge and listening-port hint when dispatcher is running', async () => {
		getDispatcherConfig.mockResolvedValueOnce({
			enabled: true,
			running: true,
			listen_addr: '127.0.0.1:9443',
			xray_target: 'http://127.0.0.1:9008',
			tg_target: 'http://127.0.0.1:8085',
			routes: [],
			default_action: '404',
		});
		const onStatusChange = vi.fn<(running: boolean) => void>();

		render(CDNDispatcherCard, { props: { onStatusChange } });

		const badge = await screen.findByTestId('dispatcher-status-badge');
		expect(badge).toHaveClass('badge-success');
		expect(badge).toHaveTextContent(m.servers_dispatcher_status_running({ port: '9443' }));

		expect(screen.getByTestId('dispatcher-status-note')).toHaveTextContent(
			m.servers_dispatcher_running_hint({ port: '9443' }),
		);
		await waitFor(() => expect(onStatusChange).toHaveBeenCalledWith(true));
	});

	// Мутация: показывать успех при предупреждении.
	it('shows the warning when routes are saved but Telegram domains are not', async () => {
		const cfg: CDNDispatcherConfig = {
			enabled: true, running: true, listen_addr: ':9009', xray_target: '', tg_target: '', routes: [], default_action: '404',
		};
		getDispatcherConfig.mockResolvedValueOnce(cfg);
		updateDispatcherConfig.mockResolvedValueOnce({ ...cfg, warning: 'домены Telegram не обновлены' });
		render(CDNDispatcherCard, { props: {} });
		await screen.findByTestId('dispatcher-status-badge');
		await fireEvent.click(screen.getByRole('button', { name: new RegExp(m.servers_cdn_save_changes()) }));
		await waitFor(() => expect(notifications.warning).toHaveBeenCalledWith('домены Telegram не обновлены'));
		expect(notifications.success).not.toHaveBeenCalled();
	});

	// Настройки VLESS и Telegram сменились в другой вкладке, пока карточка открыта.
	it('не возвращает чужие поля, загруженные при открытии', async () => {
		const opened: CDNDispatcherConfig = {
			enabled: true, running: true, listen_addr: ':9009', xray_target: 'http://127.0.0.1:9008', tg_target: 'http://127.0.0.1:8085',
			xray_path_prefix: '/old', default_action: '404',
			routes: [{ id: 'r', domain: 'tg.example.com', description: '', route_xray: false, route_telegram: true, enabled: true }],
		};
		const current: CDNDispatcherConfig = { ...opened, listen_addr: ':9443', tg_target: 'http://127.0.0.1:18500', xray_path_prefix: '/new', routes: [], default_action: 'reject' };
		getDispatcherConfig.mockResolvedValueOnce(opened).mockResolvedValueOnce(current);
		updateDispatcherConfig.mockResolvedValueOnce(current);
		render(CDNDispatcherCard, { props: {} });
		await screen.findByTestId('dispatcher-status-badge');
		await fireEvent.click(screen.getByRole('button', { name: new RegExp(m.servers_cdn_save_changes()) }));
		await waitFor(() =>
			expect(updateDispatcherConfig).toHaveBeenCalledWith({
				...current,
				tg_target: opened.tg_target,
				routes: opened.routes,
				expected_routes: opened.routes,
				default_action: '404',
			}),
		);
	});

	// Мутации: не перечитывать после 409; слать в expected_routes правленые маршруты.
	it('после отказа ROUTES_CHANGED показывает свежие маршруты и сверяется уже с ними', async () => {
		const route = (domain: string) => ({ id: domain, domain, description: '', route_xray: false, route_telegram: true, enabled: true });
		const opened: CDNDispatcherConfig = {
			enabled: true, running: true, listen_addr: ':9009', xray_target: '', tg_target: '', default_action: '404',
			routes: [route('old.example.com')],
		};
		const current: CDNDispatcherConfig = { ...opened, routes: [route('new.example.com')] };
		getDispatcherConfig.mockResolvedValueOnce(opened).mockResolvedValue(current);
		updateDispatcherConfig
			.mockRejectedValueOnce(Object.assign(new Error('raw'), { status: 409, body: { code: 'ROUTES_CHANGED' } }))
			.mockResolvedValueOnce(current);
		render(CDNDispatcherCard, { props: {} });
		await screen.findByText('old.example.com');
		const save = () => fireEvent.click(screen.getByRole('button', { name: new RegExp(m.servers_cdn_save_changes()) }));

		await save();
		await screen.findByText('new.example.com');
		expect(screen.queryByText('old.example.com')).not.toBeInTheDocument();
		expect(notifications.error).toHaveBeenCalledWith(m.servers_cdn_routes_changed());

		await fireEvent.click(screen.getByRole('button', { name: m.servers_cdn_route_disable() }));
		await save();
		await waitFor(() => expect(updateDispatcherConfig).toHaveBeenCalledTimes(2));
		expect(updateDispatcherConfig.mock.calls[1][0]).toMatchObject({
			routes: [{ ...route('new.example.com'), enabled: false }],
			expected_routes: current.routes,
		});
	});
});
