import { describe, it, expect, vi, beforeEach } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import XrayShareModal from './XrayShareModal.svelte';
import { api } from '$lib/api/client';
import type { XrayShareLinks } from '$lib/types';

vi.mock('$lib/api/client', () => ({
	api: {
		getDispatcherConfig: vi.fn(),
		getXrayReality: vi.fn(),
		getXrayClientLinks: vi.fn(),
	},
}));

vi.mock('$lib/stores/notifications', () => ({
	notifications: { success: vi.fn(), error: vi.fn() },
}));

// Вкладки форматов (canonical Tabs) меряют ширину через ResizeObserver — в jsdom его нет.
vi.stubGlobal(
	'ResizeObserver',
	class {
		observe() {}
		unobserve() {}
		disconnect() {}
	},
);

vi.mock('$lib/utils/qrSvg', () => ({
	renderCrispQrDataUrl: vi.fn().mockResolvedValue('data:image/svg+xml;base64,test'),
}));

function makeLinks(host = 'connect.demo.crazedns.ru'): XrayShareLinks {
	return {
		vless_url: `vless://11111111-1111-4111-8111-111111111111@${host}:443?encryption=none&security=tls&sni=connect.demo.crazedns.ru&alpn=http/1.1&type=xhttp&host=connect.demo.crazedns.ru&path=%2Fcdn-bridge&mode=stream-one#Phone`,
		happ_json: `{"address":"${host}","sni":"connect.demo.crazedns.ru"}`,
		singbox_json: `{"server":"${host}"}`,
		mihomo_yaml: `  server: ${host}`,
		remark: 'Phone',
		uuid: '11111111-1111-4111-8111-111111111111',
	};
}

describe('XrayShareModal', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		vi.mocked(api.getDispatcherConfig).mockResolvedValue({
			enabled: true,
			listen_port: 9009,
			routes: [],
		} as never);
		vi.mocked(api.getXrayReality).mockResolvedValue(null as never);
	});

	it('shows allow_lan hint when allowLan is true', async () => {
		vi.mocked(api.getXrayClientLinks).mockResolvedValueOnce(makeLinks('connect.demo.crazedns.ru'));

		const { getByText } = render(XrayShareModal, {
			open: true,
			clientId: '11111111-1111-4111-8111-111111111111',
			clientRemark: 'Phone',
			endpoints: [
				{
					id: 'ep-kd',
					name: 'KeenDNS',
					enabled: true,
					connection_way: 'direct',
					origin_type: 'cloud_address',
					public_domain: 'connect.demo.crazedns.ru',
					mode: 'stream-one',
				},
			],
			allowLan: true,
			onclose: vi.fn(),
		});

		await waitFor(() => expect(getByText(/Доступ к локальной сети роутера включён/)).toBeTruthy());
		expect(api.getXrayClientLinks).toHaveBeenCalledWith(
			'11111111-1111-4111-8111-111111111111',
			'connect.demo.crazedns.ru',
			'ep-kd'
		);
	});

	it('hides allow_lan hint when allowLan is false', async () => {
		vi.mocked(api.getXrayClientLinks).mockResolvedValueOnce(makeLinks('connect.demo.crazedns.ru'));
		const { queryByText, getByText } = render(XrayShareModal, {
			open: true,
			clientId: '11111111-1111-4111-8111-111111111111',
			clientRemark: 'Phone',
			publicDomain: 'connect.demo.crazedns.ru',
			allowLan: false,
			onclose: vi.fn(),
		});

		await waitFor(() => expect(getByText(/vless:\/\//)).toBeTruthy());
		expect(queryByText(/Доступ к локальной сети роутера включён/)).toBeNull();
	});

	it('форматы — вкладками: Clash YAML показывает конфиг mihomo', async () => {
		vi.mocked(api.getXrayClientLinks).mockResolvedValueOnce(makeLinks('connect.demo.crazedns.ru'));
		render(XrayShareModal, {
			open: true,
			clientId: '11111111-1111-4111-8111-111111111111',
			clientRemark: 'Phone',
			publicDomain: 'connect.demo.crazedns.ru',
			onclose: vi.fn(),
		});
		await waitFor(() => expect(screen.getByText(/vless:\/\//)).toBeTruthy());
		const yamlTabs = screen.getAllByRole('button', { name: 'Clash YAML' });
		await fireEvent.click(yamlTabs[0]);
		await waitFor(() => expect(screen.getByText(/server: connect\.demo\.crazedns\.ru/)).toBeTruthy());
	});
});
