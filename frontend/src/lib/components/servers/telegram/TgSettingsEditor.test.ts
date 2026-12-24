// Окно настроек Telegram-прокси: «Подключение», «Вышестоящие серверы»,
// «Безопасность», «Диагностика» на одном экране. «Сохранить» шлёт только
// изменённое; действия безопасности — сразу, с подтверждением.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { TgWebProxyConfig, TgWebProxyStatus } from '$lib/types';
import { tgConfig, tgStatus } from './tgFixtures.test-util';

const api = vi.hoisted(() => ({
	getTgWebProxyConfig: vi.fn(),
	getWizardCapabilities: vi.fn(),
	updateTgWebProxyConfig: vi.fn(),
	tgWebProxyAction: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));
const notify = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() }));
vi.mock('$lib/stores/notifications', () => ({ notifications: notify }));
const goto = vi.hoisted(() => vi.fn());
vi.mock('$app/navigation', () => ({ goto }));
const h = vi.hoisted(() => ({ checks: null as Record<string, unknown> | null }));
vi.mock('../wizard/ConnectionChecks.svelte', () => ({
	default: (_anchor: unknown, props: Record<string, unknown>) => {
		h.checks = props;
	},
}));
vi.stubGlobal(
	'ResizeObserver',
	class {
		observe() {}
		unobserve() {}
		disconnect() {}
	},
);

import TgSettingsEditor from './TgSettingsEditor.svelte';

function setup(cfg: TgWebProxyConfig = tgConfig(), keendns: unknown = null) {
	api.getTgWebProxyConfig.mockResolvedValue(cfg);
	api.getWizardCapabilities.mockResolvedValue({
		egress_options: [
			{ id: 'direct', kind: 'direct', name: 'WAN', iface: 'direct', available: true },
			{ id: 'awg1', kind: 'interface', name: 'Office', iface: 'nwg1', available: true },
		],
		keendns,
	});
	api.updateTgWebProxyConfig.mockImplementation(async (c: Partial<TgWebProxyConfig>) => ({ ...cfg, ...c }));
}

async function mount(st: TgWebProxyStatus = tgStatus(), over: Record<string, unknown> = {}) {
	const props = { status: st, onclose: vi.fn(), onsaved: vi.fn(), onopenwizard: vi.fn(), ...over };
	const r = render(TgSettingsEditor, { props });
	await screen.findByLabelText(m.servers_tg_direct_host_label());
	return { props, ...r };
}

const input = (label: string) => screen.getByLabelText<HTMLInputElement>(label);
const save = () => fireEvent.click(screen.getByRole('button', { name: m.common_save() }));
const patch = () => api.updateTgWebProxyConfig.mock.calls.at(-1)?.[0];

async function pick(label: string, option: string, index = 0) {
	await fireEvent.click(screen.getAllByLabelText(label)[index]);
	await fireEvent.click(screen.getByRole('option', { name: option }));
}

beforeEach(() => {
	vi.clearAllMocks();
	h.checks = null;
});
afterEach(() => cleanup());

describe('TgSettingsEditor: экран', () => {
	it('все группы прежних вкладок видны сразу, поля заполнены из конфига', async () => {
		setup();
		await mount();
		for (const g of [
			m.servers_tg_group_connection(),
			m.servers_tg_domains_title(),
			m.servers_tg_group_upstreams(),
			m.servers_tg_group_security(),
			m.servers_tg_group_diagnostics(),
		]) {
			expect(screen.getByRole('heading', { name: g })).toBeTruthy();
		}
		expect(input(m.servers_tg_direct_host_label()).value).toBe('tg.example.com');
		expect(input(m.servers_tg_direct_port_label()).value).toBe('8443');
		expect(input(m.servers_tg_tls_domain_label()).value).toBe('www.google.com');
		expect(input(m.servers_tg_domain_label()).value).toBe('tg.example.com');
		expect(screen.getByText(m.servers_tg_rotate_btn())).toBeTruthy();
		expect(screen.getByText(m.servers_tg_clear_cache_btn())).toBeTruthy();
		// Отозвать нечего — ссылки нет.
		expect(screen.queryByText(m.servers_tg_revoke_now())).toBeNull();
		expect(h.checks).toMatchObject({ kind: 'tgwebproxy' });
		expect(h.checks?.autoRun).toBeFalsy();
	});

	it('без правок «Сохранить» просто закрывает окно', async () => {
		setup();
		const { props } = await mount();
		await save();
		expect(api.updateTgWebProxyConfig).not.toHaveBeenCalled();
		expect(props.onclose).toHaveBeenCalled();
	});

	it('шлётся только изменённое поле', async () => {
		setup();
		const { props } = await mount();
		await fireEvent.input(input(m.servers_tg_tls_domain_label()), { target: { value: 'www.apple.com' } });
		await save();
		await waitFor(() => expect(api.updateTgWebProxyConfig).toHaveBeenCalledTimes(1));
		expect(patch()).toEqual({ tls_domain: 'www.apple.com' });
		await waitFor(() => expect(props.onclose).toHaveBeenCalled());
		expect(props.onsaved).toHaveBeenCalled();
	});

	it('новый статус (SSE) не перетирает правку', async () => {
		setup();
		const { rerender } = await mount();
		await fireEvent.input(input(m.servers_tg_tls_domain_label()), { target: { value: 'www.apple.com' } });
		await rerender({ status: tgStatus({ running: false, tls_domain: 'other' }) });
		expect(input(m.servers_tg_tls_domain_label()).value).toBe('www.apple.com');
		expect(api.getTgWebProxyConfig).toHaveBeenCalledTimes(1);
	});

	it('сбой — окно остаётся, сообщение называет ошибку', async () => {
		setup();
		api.updateTgWebProxyConfig.mockRejectedValue(new Error('operation in progress'));
		const { props } = await mount();
		await fireEvent.input(input(m.servers_tg_tls_domain_label()), { target: { value: 'www.apple.com' } });
		await save();
		expect((await screen.findByRole('alert')).textContent).toContain('operation in progress');
		expect(props.onclose).not.toHaveBeenCalled();
		expect(props.onsaved).not.toHaveBeenCalled();
	});

	it('ссылки «Открыть мастер» и «Домены внешнего доступа» уходят из окна', async () => {
		setup();
		const { props } = await mount();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_tg_settings_open_wizard() }));
		expect(props.onclose).toHaveBeenCalled();
		expect(props.onopenwizard).toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_tg_settings_dispatcher() }));
		expect(goto).toHaveBeenCalledWith('/servers/external?focus=dispatcher');
	});
});

describe('TgSettingsEditor: подключение', () => {
	it('порт: сохранённый недопустимый не мешает, новый недопустимый — ошибка; WAN-подсказки', async () => {
		setup(tgConfig({ direct_port: 443 }));
		await mount();
		expect((await screen.findByRole('alert')).textContent).toContain(m.servers_tg_direct_wan_bad_port());
		await fireEvent.input(input(m.servers_tg_tls_domain_label()), { target: { value: 'www.apple.com' } });
		await save();
		await waitFor(() => expect(api.updateTgWebProxyConfig).toHaveBeenCalledTimes(1));
		expect(patch()).toEqual({ tls_domain: 'www.apple.com' });
	});

	it('новый порт 22 — отказ; 9443 и пустой адрес — подсказки и запрос с ними', async () => {
		setup();
		await mount();
		await fireEvent.input(input(m.servers_tg_direct_port_label()), { target: { value: '22' } });
		await save();
		expect(api.updateTgWebProxyConfig).not.toHaveBeenCalled();
		expect(screen.getAllByText(m.servers_ext_wiz_s3_direct_port_invalid()).length).toBeGreaterThan(0);

		await fireEvent.input(input(m.servers_tg_direct_port_label()), { target: { value: '9443' } });
		await screen.findByText(m.servers_tg_direct_wan_opens({ port: 9443 }));
		await fireEvent.input(input(m.servers_tg_direct_host_label()), { target: { value: '' } });
		await screen.findByText(m.servers_tg_direct_wan_no_host({ port: 9443 }));
		await save();
		await waitFor(() => expect(api.updateTgWebProxyConfig).toHaveBeenCalledTimes(1));
		expect(patch()).toEqual({ direct_host: '', direct_port: 9443 });
	});

	it('KeenDNS третьего уровня — подставляется одной кнопкой, облачный режим предупреждает', async () => {
		setup(tgConfig({ scenario: 'direct_fake_tls', direct_host: '' }), {
			state: 'supported',
			enabled: true,
			domain: 'dacha.example.keenetic.pro',
			mode: 'cloud',
			cert_ok: false,
			publications: [],
			wan_ip: '10.20.30.40',
			wan_ip_private: true,
		});
		await mount();
		await fireEvent.click(screen.getByRole('button', { name: /dacha\.example\.keenetic\.pro/ }));
		expect(input(m.servers_tg_direct_host_label()).value).toBe('dacha.example.keenetic.pro');
		expect(screen.getByText(m.servers_tg_direct_host_cloud_warn({ domain: 'dacha.example.keenetic.pro' }))).toBeTruthy();
	});

	it('домен веб-подключения: правка уходит списком доменов с пресетом первого', async () => {
		setup();
		await mount();
		await fireEvent.input(input(m.servers_tg_domain_label()), { target: { value: 'tg2.example.com' } });
		await save();
		await waitFor(() => expect(api.updateTgWebProxyConfig).toHaveBeenCalledTimes(1));
		const p = patch();
		expect(Object.keys(p).sort()).toEqual(['carrier_mode', 'endpoints', 'network_preset']);
		expect(p.endpoints[0]).toMatchObject({ id: 'ep-1', hostname: 'tg2.example.com', preset: 'static_ip' });
		expect(p.network_preset).toBe('static_ip');
	});

	it('прямой домен: «Одно» соединение сохраняется режимом домена и всего прокси', async () => {
		setup();
		await mount();
		const carrier = () => screen.getByLabelText<HTMLButtonElement>(m.servers_tg_carrier_label());
		expect(carrier().textContent).toContain(m.servers_tg_carrier_lanes());
		await fireEvent.click(carrier());
		await fireEvent.click(await screen.findByRole('option', { name: m.servers_tg_carrier_single() }));
		await save();
		await waitFor(() => expect(api.updateTgWebProxyConfig).toHaveBeenCalledTimes(1));
		expect(patch().endpoints[0].carrier_mode).toBe('websocket');
		expect(patch().carrier_mode).toBe('websocket');
	});

	it('домен через CDN — выбора соединений нет, режим задаёт схема', async () => {
		const cfg = tgConfig();
		cfg.endpoints![0] = { ...cfg.endpoints![0], preset: 'cdn_static', carrier_mode: 'https-lanes', is_cdn: true };
		setup(cfg);
		await mount();
		expect(screen.getByLabelText(m.servers_tg_domain_scheme())).toBeTruthy();
		expect(screen.queryByLabelText(m.servers_tg_carrier_label())).toBeNull();
	});

	it('пустой TLS-домен — ошибка у поля, запроса нет', async () => {
		setup();
		await mount();
		await fireEvent.input(input(m.servers_tg_tls_domain_label()), { target: { value: ' ' } });
		await save();
		expect(api.updateTgWebProxyConfig).not.toHaveBeenCalled();
		expect(screen.getByText(m.servers_tg_tls_domain_required())).toBeTruthy();
	});
});

describe('TgSettingsEditor: вышестоящие серверы', () => {
	it('direct через интерфейс и socks5 с весом — уходят списком каналов', async () => {
		setup();
		await mount();
		await pick(m.tg_upstreams_iface_label(), 'Office');
		await fireEvent.click(screen.getByRole('button', { name: m.tg_upstreams_add() }));
		await pick(m.tg_upstreams_type_label(), m.tg_upstreams_type_socks5(), 1);
		await fireEvent.input(input(m.tg_upstreams_socks_addr_label()), { target: { value: '10.0.0.2:1080' } });
		await fireEvent.input(screen.getAllByLabelText(m.tg_upstreams_weight_label())[1], { target: { value: '5' } });
		await save();
		await waitFor(() => expect(api.updateTgWebProxyConfig).toHaveBeenCalledTimes(1));
		const p = patch();
		expect(Object.keys(p).sort()).toEqual(['upstream_device', 'upstreams']);
		expect(p.upstreams[0]).toMatchObject({ type: 'direct', device: 'nwg1', weight: 1, enabled: true });
		expect(p.upstreams[1]).toMatchObject({ type: 'socks5', address: '10.0.0.2:1080', weight: 5, enabled: true, device: '' });
		expect(p.upstream_device).toBe('nwg1');
	});

	it('неверный адрес socks5 — ошибка, запроса нет', async () => {
		setup();
		await mount();
		await pick(m.tg_upstreams_type_label(), m.tg_upstreams_type_socks5());
		await fireEvent.input(input(m.tg_upstreams_socks_addr_label()), { target: { value: 'nohost' } });
		await save();
		expect(api.updateTgWebProxyConfig).not.toHaveBeenCalled();
		expect(screen.getByText(m.tg_upstreams_validation_socks())).toBeTruthy();
	});
});

describe('TgSettingsEditor: безопасность', () => {
	it.each([
		['rotate_secret', () => m.servers_tg_rotate_btn(), () => m.servers_tg_rotate_title(), () => m.servers_tg_rotate_confirm()],
		['revoke_legacy', () => m.servers_tg_revoke_now(), () => m.servers_tg_revoke_title(), () => m.servers_tg_revoke_confirm()],
		['clear_scanner_cache', () => m.servers_tg_clear_cache_btn(), () => m.servers_tg_clear_cache_title(), () => m.servers_tg_clear_cache_confirm()],
	])('%s — после подтверждения, окно остаётся', async (action, linkName, title, confirm) => {
		setup();
		api.tgWebProxyAction.mockResolvedValue(tgStatus());
		const { props } = await mount(tgStatus({ legacy_active: true, legacy_expires_at: '2026-12-27T10:00:00Z' }));
		await fireEvent.click(screen.getByRole('button', { name: linkName() }));
		const dialog = await screen.findByRole('dialog', { name: title() });
		expect(api.tgWebProxyAction).not.toHaveBeenCalled();
		await fireEvent.click(within(dialog).getByRole('button', { name: confirm() }));
		await waitFor(() => expect(api.tgWebProxyAction).toHaveBeenCalledWith(action));
		await waitFor(() => expect(props.onsaved).toHaveBeenCalled());
		expect(props.onclose).not.toHaveBeenCalled();
	});

	it('отмена подтверждения — запроса нет', async () => {
		setup();
		await mount();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_tg_rotate_btn() }));
		const dialog = await screen.findByRole('dialog', { name: m.servers_tg_rotate_title() });
		await fireEvent.click(within(dialog).getByRole('button', { name: m.common_cancel() }));
		expect(api.tgWebProxyAction).not.toHaveBeenCalled();
	});
});

describe('TgSettingsEditor: замечания ревью', () => {
	it('домен без описания: ввели и стёрли описание — не правка, окно просто закрывается', async () => {
		const cfg = tgConfig();
		delete cfg.endpoints![0].description;
		setup(cfg);
		const { props } = await mount();
		const desc = input(m.servers_tg_domain_desc_label());
		await fireEvent.input(desc, { target: { value: 'x' } });
		await fireEvent.input(desc, { target: { value: '' } });
		await save();
		expect(api.updateTgWebProxyConfig).not.toHaveBeenCalled();
		expect(props.onclose).toHaveBeenCalled();
	});

	it('пока идёт сохранение — действия безопасности недоступны', async () => {
		setup();
		let finish: () => void = () => {};
		api.updateTgWebProxyConfig.mockImplementation(() => new Promise<void>((r) => (finish = r)));
		await mount(tgStatus({ legacy_active: true }));
		await fireEvent.input(input(m.servers_tg_direct_host_label()), { target: { value: 'other.example.com' } });
		await save();
		for (const name of [m.servers_tg_rotate_btn(), m.servers_tg_revoke_now(), m.servers_tg_clear_cache_btn()]) {
			expect(screen.getByRole<HTMLButtonElement>('button', { name }).disabled).toBe(true);
		}
		finish();
	});

	it('подтверждение отзыва — одним ключом текста', async () => {
		setup();
		await mount(tgStatus({ legacy_active: true }));
		await fireEvent.click(screen.getByRole('button', { name: m.servers_tg_revoke_now() }));
		const dialog = await screen.findByRole('dialog', { name: m.servers_tg_revoke_title() });
		expect(within(dialog).getByText(m.servers_tg_revoke_body())).toBeTruthy();
	});

	it('SOCKS5: адрес не подставляется, пустой не уходит на сервер', async () => {
		setup();
		await mount();
		await pick(m.tg_upstreams_type_label(), m.tg_upstreams_type_socks5());
		expect(input(m.tg_upstreams_socks_addr_label()).value).toBe('');
		await save();
		expect(api.updateTgWebProxyConfig).not.toHaveBeenCalled();
		expect(screen.getByText(m.tg_upstreams_validation_socks())).toBeTruthy();
	});

	it('очистка кэша сканеров — onsaved с признаком «ссылки прежние»; ротация — без него', async () => {
		setup();
		api.tgWebProxyAction.mockResolvedValue(tgStatus());
		const { props } = await mount();
		for (const [btn, title, ok, flag] of [
			[m.servers_tg_clear_cache_btn(), m.servers_tg_clear_cache_title(), m.servers_tg_clear_cache_confirm(), true],
			[m.servers_tg_rotate_btn(), m.servers_tg_rotate_title(), m.servers_tg_rotate_confirm(), false],
		] as const) {
			props.onsaved.mockClear();
			await fireEvent.click(screen.getByRole('button', { name: btn }));
			const dialog = await screen.findByRole('dialog', { name: title });
			await fireEvent.click(within(dialog).getByRole('button', { name: ok }));
			await waitFor(() => expect(props.onsaved).toHaveBeenCalledWith(flag));
		}
	});
});

describe('TgSettingsEditor: восстановление', () => {
	const apiError = (message: string, code?: string) =>
		Object.assign(new Error(message), { status: 503, body: { error: true, message, code } });

	it('отказ с кодом RECOVERY_REQUIRED — переведённый текст, не английский', async () => {
		const raw = 'recovery_required: service requires manual or successful recovery before mutating configuration';
		setup();
		api.updateTgWebProxyConfig.mockRejectedValue(apiError(raw, 'RECOVERY_REQUIRED'));
		const { props } = await mount();
		await fireEvent.input(input(m.servers_tg_direct_host_label()), { target: { value: 'other.example.com' } });
		await save();
		expect(await screen.findByText(`${m.save_error_title()}: ${m.servers_tg_recovery_error()}`)).toBeTruthy();
		expect(screen.queryByText(raw, { exact: false })).toBeNull();
		expect(props.onclose).not.toHaveBeenCalled();
	});

	it('текст без кода — по нему не угадываем, дословно под «Подробности»', async () => {
		const raw = 'recovery_required: looks like recovery, but no code';
		setup();
		api.updateTgWebProxyConfig.mockRejectedValue(apiError(raw, 'SERVER_ERROR'));
		await mount();
		await fireEvent.input(input(m.servers_tg_direct_host_label()), { target: { value: 'other.example.com' } });
		await save();
		expect(await screen.findByText(`${m.save_error_title()}: ${m.failure_technical()}`)).toBeTruthy();
		expect(screen.getByText(raw).tagName).toBe('DETAILS');
	});
});
