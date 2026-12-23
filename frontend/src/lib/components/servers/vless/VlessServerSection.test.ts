// Страница VLESS в виде роутера: плашки недоступности, «не настроен» с мастером,
// раздел «Сервер» со строками и ссылками, окна проверки, выхода и сброса.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { clearServerVerification } from '$lib/stores/serverVerification';
import { invalidateResource } from '$lib/stores/storeRegistry';
import type { XrayConfig, XrayStatus } from '$lib/types';
import type { EgressOption } from '$lib/types/serverWizard';
import { config, reality, status } from './vlessFixtures.test-util';

const api = vi.hoisted(() => ({
	getXrayServerConfig: vi.fn(),
	getXrayTuning: vi.fn(),
	getWizardCapabilities: vi.fn(),
	getXrayReality: vi.fn(),
	verifyWizard: vi.fn(),
	xrayServerAction: vi.fn(),
	resetVlessServer: vi.fn(),
	addXrayClient: vi.fn(),
	updateXrayServerConfig: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));
vi.mock('$lib/stores/notifications', () => ({
	notifications: { success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() },
}));
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
const h = vi.hoisted(() => ({
	wizard: null as Record<string, unknown> | null,
	checks: null as Record<string, unknown> | null,
}));
vi.mock('../external-access/ExternalAccessWizard.svelte', () => ({
	default: (_anchor: unknown, props: Record<string, unknown>) => {
		h.wizard = props;
	},
}));
vi.mock('../wizard/ConnectionChecks.svelte', () => ({
	default: (_anchor: unknown, props: Record<string, unknown>) => {
		h.checks = props;
	},
}));

// Dropdown меряет панель через ResizeObserver — в jsdom его нет.
vi.stubGlobal(
	'ResizeObserver',
	class {
		observe() {}
		unobserve() {}
		disconnect() {}
	},
);

import VlessServerSection from './VlessServerSection.svelte';

const tunnelOff: EgressOption = {
	id: 'awg1',
	name: 'Office',
	iface: 'nwg1',
	kind: 'interface',
	owner: 'awg',
	available: false,
	unavailable_reason: 'tunnel is down',
	supports_tcp: true,
	supports_udp: true,
	generation: 1,
};

function setup(cfg: XrayConfig | null = config(), egress: EgressOption[] = []) {
	if (cfg) api.getXrayServerConfig.mockResolvedValue(cfg);
	else api.getXrayServerConfig.mockRejectedValue(new Error('config 500'));
	api.getXrayTuning.mockResolvedValue(null);
	api.getWizardCapabilities.mockResolvedValue({ egress_options: egress, keendns: null });
	api.getXrayReality.mockResolvedValue(reality({ enabled: false, public_key: '' }));
}

function mount(st: XrayStatus = status()) {
	const props = { status: st, onrefresh: vi.fn() };
	render(VlessServerSection, { props });
	return props;
}

const serverHeading = () => screen.findByRole('heading', { name: new RegExp(`^${m.servers_vless_server_title()}`) });

beforeEach(() => {
	vi.clearAllMocks();
	clearServerVerification('xray');
	h.wizard = null;
	h.checks = null;
});
afterEach(() => cleanup());

describe('VlessServerSection: плашки', () => {
	it('пока данные грузятся — скелет, а не текст', async () => {
		setup();
		api.getXrayServerConfig.mockReturnValue(new Promise(() => {}));
		mount();
		const busy = await screen.findByRole('status', { name: m.servers_xray_loading() });
		expect(busy.querySelector('.skeleton')).not.toBeNull();
		expect(screen.queryByText(m.servers_xray_loading())).toBeNull();
	});

	it('пакет не установлен — без плашки «не настроен»', async () => {
		setup(config({ enabled: false, public_domain: '', endpoints: [], clients: [] }));
		mount(status({ installed: false, running: false }));
		await screen.findByText(m.servers_vless_not_installed_title());
		await waitFor(() => expect(api.getXrayReality).toHaveBeenCalled());
		await new Promise((r) => setTimeout(r, 0));
		expect(screen.queryByText(m.servers_vless_unconfigured())).toBeNull();
		expect(screen.queryByRole('status', { name: m.servers_xray_loading() })).toBeNull();
	});

	it('пакет не установлен — плашка и «Повторить»', async () => {
		setup();
		const props = mount(status({ installed: false, running: false }));
		const plate = (await screen.findByText(m.servers_vless_not_installed_title())).closest('.kv-plate') as HTMLElement;
		await fireEvent.click(within(plate).getByRole('button', { name: m.common_retry() }));
		expect(props.onrefresh).toHaveBeenCalled();
	});

	it('демон недоступен — причина и «Повторить»', async () => {
		setup();
		const props = mount(status({ unavailable_reason: 'socket refused' }));
		const plate = (await screen.findByText(m.servers_xray_daemon_unavailable())).closest('.kv-plate') as HTMLElement;
		expect(within(plate).getByText('socket refused')).toBeTruthy();
		await fireEvent.click(within(plate).getByRole('button', { name: m.common_retry() }));
		expect(props.onrefresh).toHaveBeenCalled();
	});

	it('нужно восстановление — причина и «Сбросить» открывает окно сброса', async () => {
		setup();
		mount(status({ recovery_required: true, recovery_reason: 'malformed JSON' }));
		const plate = (await screen.findByText(m.servers_xray_recovery_title())).closest('.kv-plate') as HTMLElement;
		expect(within(plate).getByText('malformed JSON')).toBeTruthy();
		await fireEvent.click(within(plate).getByRole('button', { name: m.server_reset_confirm_button() }));
		expect(await screen.findByRole('dialog', { name: m.server_reset_vless_modal_title() })).toBeTruthy();
	});

	it('конфиг не прочитан — плашка с ошибкой, без раздела', async () => {
		setup(null);
		mount();
		expect(await screen.findByText(/config 500/)).toBeTruthy();
		expect(screen.queryByRole('heading', { name: new RegExp(`^${m.servers_vless_server_title()}`) })).toBeNull();
	});
});

describe('VlessServerSection: загрузка', () => {
	it('подсказка servers.ingress во время первой загрузки не оставляет скелет', async () => {
		setup();
		let release!: (v: unknown) => void;
		api.getWizardCapabilities.mockReturnValue(new Promise((r) => (release = r)));
		mount();
		await waitFor(() => expect(api.getWizardCapabilities).toHaveBeenCalled());
		invalidateResource('servers.ingress');
		await waitFor(() => expect(api.getXrayServerConfig.mock.calls.length).toBeGreaterThan(1));
		release({ egress_options: [], keendns: null });
		expect(await serverHeading()).toBeTruthy();
	});
});

describe('VlessServerSection: не настроен', () => {
	const bare = () => config({ enabled: false, public_domain: '', endpoints: [], clients: [] });

	it('плашка; «Настроить подключение» — мастер сразу на VLESS', async () => {
		setup(bare());
		mount(status({ running: false }));
		await fireEvent.click(await screen.findByRole('button', { name: m.servers_xray_setup_connection() }));
		expect(screen.getByText(m.servers_vless_unconfigured())).toBeTruthy();
		await waitFor(() => expect(h.wizard).toMatchObject({ open: true, initialKind: 'xray' }));
	});

	it('«Ручные настройки» — окно настроек', async () => {
		setup(bare());
		mount(status({ running: false }));
		await fireEvent.click(await screen.findByRole('button', { name: m.servers_xray_manual_settings() }));
		expect(await screen.findByRole('dialog', { name: m.servers_vless_settings_title() })).toBeTruthy();
	});
});

describe('VlessServerSection: раздел «Сервер»', () => {
	it('ссылки: Настройки · Проверить · Выход · Остановить · Перезапустить · Сбросить', async () => {
		setup();
		mount();
		const section = (await serverHeading()).closest('section')!;
		const links = [...section.querySelectorAll('.kv-links button')].map((b) => b.textContent?.trim());
		expect(links).toEqual([
			m.servers_xray_settings(),
			m.common_check(),
			m.servers_vless_link_egress(),
			m.common_stop(),
			m.common_restart(),
			m.server_reset_confirm_button(),
		]);
	});

	it('остановлен — «Запустить» → xrayServerAction(start)', async () => {
		setup();
		api.xrayServerAction.mockResolvedValue(status({ running: true }));
		const props = mount(status({ running: false }));
		await serverHeading();
		await fireEvent.click(screen.getByRole('button', { name: m.common_start() }));
		await waitFor(() => expect(api.xrayServerAction).toHaveBeenCalledWith('start'));
		await waitFor(() => expect(props.onrefresh).toHaveBeenCalled());
	});

	it('строки: выход в интернет и ядро', async () => {
		setup();
		mount(status({ version: '1.2', pid: 77 }));
		const section = (await serverHeading()).closest('section')!;
		expect(within(section).getByText(m.servers_xray_strip_egress())).toBeTruthy();
		expect(section.textContent).toContain('awgm-xhttpd v1.2 · PID 77');
	});

	it('«Проверить» — verifyWizard(xray), итог в строке; «Подробнее» — окно с результатом', async () => {
		setup();
		api.verifyWizard.mockResolvedValue({
			kind: 'xray',
			checked_at: '2026-12-20T12:40:00Z',
			state_fingerprint: '',
			scope: '',
			scope_note: '',
			overall_status: 'blocked',
			checks: [],
		});
		mount();
		await serverHeading();
		await fireEvent.click(screen.getByRole('button', { name: m.common_check() }));
		await waitFor(() => expect(api.verifyWizard).toHaveBeenCalledWith('xray'));
		const row = screen.getByText(m.servers_vless_row_check()).closest('.kv-row') as HTMLElement;
		await waitFor(() => expect(row.textContent).toMatch(new RegExp(m.servers_vless_check_blocked({ time: '' }).trim().slice(0, 8))));
		await fireEvent.click(within(row).getByRole('button', { name: m.servers_xray_details() }));
		expect(await screen.findByRole('dialog', { name: m.servers_vless_check_title() })).toBeTruthy();
		expect(h.checks).toMatchObject({ kind: 'xray' });
	});

	it('проверка не выполнилась — причина в строке, ответ сервера под «Подробности»', async () => {
		setup();
		api.verifyWizard.mockRejectedValueOnce(new Error('verify: exit 1'));
		mount();
		await serverHeading();
		await fireEvent.click(screen.getByRole('button', { name: m.common_check() }));
		const row = screen.getByText(m.servers_vless_row_check()).closest('.kv-row') as HTMLElement;
		await waitFor(() => expect(row.textContent).toContain('ошибка: роутер вернул ошибку'));
		expect(within(row).getByText('verify: exit 1').tagName).toBe('DETAILS');
	});

	for (const overall of ['warning', 'blocked'] as const) {
		it(`итог проверки ${overall} — строка «Проверка» выделена`, async () => {
			setup();
			api.verifyWizard.mockResolvedValue({
				kind: 'xray',
				checked_at: '2026-12-20T12:40:00Z',
				state_fingerprint: '',
				scope: '',
				scope_note: '',
				overall_status: overall,
				checks: [],
			});
			mount();
			await serverHeading();
			const row = screen.getByText(m.servers_vless_row_check()).closest('.kv-row') as HTMLElement;
			expect(row.querySelector('.state-warn')).toBeNull();
			await fireEvent.click(screen.getByRole('button', { name: m.common_check() }));
			await waitFor(() => expect(row.querySelector('.state-warn')).not.toBeNull());
		});
	}

	it('«Выход»: окно; недоступный туннель — с причиной', async () => {
		setup(config({ outbound_mode: 'interface', outbound_interface: 'nwg1' }), [tunnelOff]);
		mount();
		await serverHeading();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_vless_link_egress() }));
		const dialog = await screen.findByRole('dialog', { name: m.servers_xray_egress_title() });
		await fireEvent.click(within(dialog).getByRole('button', { name: m.servers_vless_egress_tunnel() }));
		expect(await screen.findByText('tunnel is down')).toBeTruthy();
	});

	it('«Сбросить»: галка «удалить домены KeenDNS» → resetVlessServer', async () => {
		setup();
		api.resetVlessServer.mockResolvedValue({});
		mount();
		await serverHeading();
		await fireEvent.click(screen.getByRole('button', { name: m.server_reset_confirm_button() }));
		const dialog = await screen.findByRole('dialog', { name: m.server_reset_vless_modal_title() });
		await fireEvent.click(within(dialog).getByRole('checkbox', { name: m.server_reset_vless_keendns_label() }));
		await fireEvent.click(within(dialog).getByRole('button', { name: m.server_reset_confirm_button() }));
		await waitFor(() => expect(api.resetVlessServer).toHaveBeenCalledWith({ delete_keendns: true }));
	});

	it('«Добавить клиента»: имя обязательно, затем addXrayClient', async () => {
		setup();
		api.addXrayClient.mockResolvedValue({ id: 'u1', remark: 'Phone', enabled: true, created_at: '' });
		const props = mount();
		await serverHeading();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_vless_clients_add() }));
		const dialog = await screen.findByRole('dialog', { name: m.servers_xray_add_device_title() });
		await fireEvent.click(within(dialog).getByRole('button', { name: m.common_add() }));
		expect(api.addXrayClient).not.toHaveBeenCalled();
		await fireEvent.input(within(dialog).getByLabelText(m.servers_vless_client_name()), { target: { value: 'Phone' } });
		await fireEvent.click(within(dialog).getByRole('button', { name: m.common_add() }));
		await waitFor(() => expect(api.addXrayClient).toHaveBeenCalledWith('Phone'));
		await waitFor(() => expect(props.onrefresh).toHaveBeenCalled());
	});
});
