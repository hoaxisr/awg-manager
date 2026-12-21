// Окно «Выход в интернет» VLESS: пишет только изменённое (выход и LAN порознь)
// поверх свежего конфига; недоступный туннель — с причиной.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { EgressOption } from '$lib/types/serverWizard';
import { config } from './vless/vlessFixtures.test-util';
import { EXTERNAL_ACCESS_LABELS } from './external-access/connectionLabels';

const api = vi.hoisted(() => ({ getXrayServerConfig: vi.fn(), updateXrayServerConfig: vi.fn() }));
vi.mock('$lib/api/client', () => ({ api }));
vi.mock('$lib/stores/notifications', () => ({
	notifications: { success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() },
}));
vi.stubGlobal(
	'ResizeObserver',
	class {
		observe() {}
		unobserve() {}
		disconnect() {}
	},
);

import XrayEgressModal from './XrayEgressModal.svelte';

const office: EgressOption = {
	id: 'awg1',
	name: 'Office',
	iface: 'nwg1',
	kind: 'interface',
	owner: 'awg',
	available: true,
	supports_tcp: true,
	supports_udp: true,
	generation: 1,
};

function mount(cfg = config(), tunnels: EgressOption[] = [office]) {
	const props = {
		config: cfg,
		tunnelInterfaces: tunnels,
		hasLegacySocksEgress: false,
		currentEgressUnavailable: false,
		onclose: vi.fn(),
		onsaved: vi.fn(),
	};
	render(XrayEgressModal, { props });
	return props;
}

const save = () => fireEvent.click(screen.getByRole('button', { name: m.common_save() }));

beforeEach(() => vi.clearAllMocks());
afterEach(() => cleanup());

describe('XrayEgressModal', () => {
	it('только LAN — выход (в том числе прежний socks) не трогается', async () => {
		api.getXrayServerConfig.mockResolvedValue(config({ outbound_mode: 'socks', outbound_socks_port: 1099 }));
		api.updateXrayServerConfig.mockResolvedValue(config());
		const props = mount(config({ outbound_mode: 'socks', outbound_socks_port: 1099 }));
		await fireEvent.click(screen.getByRole('checkbox', { name: m.servers_xray_lan_title() }));
		await save();
		await waitFor(() => expect(api.updateXrayServerConfig).toHaveBeenCalledTimes(1));
		expect(api.updateXrayServerConfig.mock.calls[0][0]).toMatchObject({
			outbound_mode: 'socks',
			outbound_socks_port: 1099,
			allow_lan: true,
		});
		await waitFor(() => expect(props.onclose).toHaveBeenCalled());
	});

	it('через туннель — режим и интерфейс; LAN из свежего конфига сохраняется', async () => {
		api.getXrayServerConfig.mockResolvedValue(config({ allow_lan: true }));
		api.updateXrayServerConfig.mockResolvedValue(config());
		mount();
		await fireEvent.click(screen.getByRole('radio', { name: EXTERNAL_ACCESS_LABELS.egressTunnel }));
		await save();
		await waitFor(() => expect(api.updateXrayServerConfig).toHaveBeenCalledTimes(1));
		expect(api.updateXrayServerConfig.mock.calls[0][0]).toMatchObject({
			outbound_mode: 'interface',
			outbound_interface: 'nwg1',
			outbound_socks_port: 0,
			allow_lan: true,
		});
	});

	it('сбой — окно открыто, сообщение с ошибкой', async () => {
		api.getXrayServerConfig.mockResolvedValue(config());
		api.updateXrayServerConfig.mockRejectedValue(new Error('iface gone'));
		const props = mount();
		await fireEvent.click(screen.getByRole('checkbox', { name: m.servers_xray_lan_title() }));
		await save();
		expect((await screen.findByRole('alert')).textContent).toContain('iface gone');
		expect(props.onclose).not.toHaveBeenCalled();
	});
});
