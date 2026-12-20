// Окно настроек VLESS: группы вместо вкладок, все видны сразу; «Сохранить»
// пишет только изменённые порты поверх свежего конфига.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { config, status } from './vlessFixtures.test-util';

const api = vi.hoisted(() => ({
	getXrayServerConfig: vi.fn(),
	updateXrayServerConfig: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));
vi.mock('$lib/stores/notifications', () => ({
	notifications: { success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() },
}));
const goto = vi.hoisted(() => vi.fn());
vi.mock('$app/navigation', () => ({ goto }));
const h = vi.hoisted(() => ({ checks: null as Record<string, unknown> | null }));
vi.mock('../wizard/ConnectionChecks.svelte', () => ({
	default: (_anchor: unknown, props: Record<string, unknown>) => {
		h.checks = props;
	},
}));

import VlessSettingsEditor from './VlessSettingsEditor.svelte';

function mount(over: Record<string, unknown> = {}) {
	const props = {
		config: config(),
		status: status(),
		shortEgressSummary: 'WAN',
		fingerprint: 'fp-1',
		onopenwizard: vi.fn(),
		onclose: vi.fn(),
		onsaved: vi.fn(),
		...over,
	};
	const r = render(VlessSettingsEditor, { props });
	return { props, ...r };
}

const listenInput = () => screen.getByLabelText<HTMLInputElement>(m.servers_vless_listen_port());
const dispatcherInput = () => screen.getByLabelText<HTMLInputElement>(m.servers_vless_dispatcher_port());

beforeEach(() => {
	vi.clearAllMocks();
	h.checks = null;
});
afterEach(() => cleanup());

describe('VlessSettingsEditor', () => {
	it('группы видны одновременно: порты, сведения, диагностика', () => {
		mount();
		expect(screen.getByRole('heading', { name: m.servers_vless_settings_ports() })).toBeTruthy();
		expect(screen.getByRole('heading', { name: m.servers_vless_settings_info() })).toBeTruthy();
		expect(screen.getByRole('heading', { name: m.servers_vless_settings_diagnostics() })).toBeTruthy();
		expect(listenInput().value).toBe('9008');
		expect(dispatcherInput().value).toBe('9009');
		// Диагностика — последняя проверка без автозапуска.
		expect(h.checks).toMatchObject({ kind: 'xray', currentFingerprint: 'fp-1' });
		expect(h.checks?.autoRun).toBeFalsy();
	});

	it('«Сохранить» — только изменённый порт поверх свежего конфига', async () => {
		api.getXrayServerConfig.mockResolvedValue(config({ dispatcher_port: 9200, allow_lan: true }));
		api.updateXrayServerConfig.mockResolvedValue(config());
		const { props } = mount();
		await fireEvent.input(listenInput(), { target: { value: '9100' } });
		await fireEvent.click(screen.getByRole('button', { name: m.common_save() }));
		await waitFor(() => expect(api.updateXrayServerConfig).toHaveBeenCalledTimes(1));
		const sent = api.updateXrayServerConfig.mock.calls[0][0];
		expect(sent.listen_port).toBe(9100);
		expect(sent.dispatcher_port).toBe(9200);
		expect(sent.allow_lan).toBe(true);
		await waitFor(() => expect(props.onclose).toHaveBeenCalled());
		expect(props.onsaved).toHaveBeenCalled();
	});

	it('без правок «Сохранить» ничего не отправляет', async () => {
		const { props } = mount();
		await fireEvent.click(screen.getByRole('button', { name: m.common_save() }));
		await waitFor(() => expect(props.onclose).toHaveBeenCalled());
		expect(api.getXrayServerConfig).not.toHaveBeenCalled();
		expect(api.updateXrayServerConfig).not.toHaveBeenCalled();
	});

	it('сбой — окно открыто, сообщение с ошибкой', async () => {
		api.getXrayServerConfig.mockResolvedValue(config());
		api.updateXrayServerConfig.mockRejectedValue(new Error('port busy'));
		const { props } = mount();
		await fireEvent.input(dispatcherInput(), { target: { value: '9300' } });
		await fireEvent.click(screen.getByRole('button', { name: m.common_save() }));
		const alert = await screen.findByRole('alert');
		expect(alert.textContent).toContain('port busy');
		expect(props.onclose).not.toHaveBeenCalled();
	});

	it('новый конфиг из SSE не перетирает набранное', async () => {
		const { rerender } = mount();
		await fireEvent.input(listenInput(), { target: { value: '9100' } });
		await rerender({ config: config({ listen_port: 9500 }) });
		expect(listenInput().value).toBe('9100');
	});

	for (const [what, value, error] of [
		['пустой', '', m.servers_port_required()],
		['0', '0', m.system_ports_invalid_port()],
		['больше 65535', '70000', m.system_ports_invalid_port()],
	] as const) {
		it(`порт ${what} — ошибка у поля, запроса нет`, async () => {
			const { props } = mount();
			await fireEvent.input(listenInput(), { target: { value } });
			expect(listenInput().value).toBe(value);
			await fireEvent.click(screen.getByRole('button', { name: m.common_save() }));
			expect(await screen.findByText(error)).toBeTruthy();
			expect(api.getXrayServerConfig).not.toHaveBeenCalled();
			expect(api.updateXrayServerConfig).not.toHaveBeenCalled();
			expect(props.onclose).not.toHaveBeenCalled();
		});
	}

	it('ссылки с правками — сначала вопрос «Отменить изменения?»', async () => {
		const { props } = mount();
		await fireEvent.input(listenInput(), { target: { value: '9100' } });
		await fireEvent.click(screen.getByRole('button', { name: m.servers_xray_open_wizard() }));
		expect(props.onopenwizard).not.toHaveBeenCalled();
		await fireEvent.click(await screen.findByRole('button', { name: m.editor_discard_confirm() }));
		expect(props.onclose).toHaveBeenCalled();
		expect(props.onopenwizard).toHaveBeenCalled();

		cleanup();
		mount();
		await fireEvent.input(listenInput(), { target: { value: '9100' } });
		await fireEvent.click(screen.getByRole('button', { name: m.servers_xray_incoming_connections() }));
		await fireEvent.click(await screen.findByRole('button', { name: m.routing_page_stay() }));
		expect(goto).not.toHaveBeenCalled();
		// «Остаться» снимает отложенный переход: обычное закрытие его не выполнит.
		await fireEvent.input(listenInput(), { target: { value: '9008' } });
		await fireEvent.click(screen.getByRole('button', { name: m.common_cancel() }));
		expect(goto).not.toHaveBeenCalled();
	});

	it('ссылки: мастер и диспетчер на «Внешнем доступе»', async () => {
		const { props } = mount();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_xray_open_wizard() }));
		expect(props.onopenwizard).toHaveBeenCalled();
		cleanup();
		mount();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_xray_incoming_connections() }));
		expect(goto).toHaveBeenCalledWith('/servers/external?focus=dispatcher');
	});
});
