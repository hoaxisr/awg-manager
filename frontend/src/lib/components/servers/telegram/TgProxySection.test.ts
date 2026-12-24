// Страница Telegram-прокси в виде роутера: плашки «не установлен / не настроен»,
// раздел «Прокси» со строками и ссылками, пользователи, окна сброса, выхода,
// ссылок и удаления. Сценарии перенесены с прежней TelegramWebProxyCard.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { clearServerVerification } from '$lib/stores/serverVerification';
import { invalidateResource } from '$lib/stores/storeRegistry';
import type { TgWebProxyConfig, TgWebProxyStatus, TelegramUser } from '$lib/types';
import { EXTERNAL_ACCESS_LABELS, formatShortEgressSummary } from '../external-access/connectionLabels';
import { tgConfig, tgReveal, tgStatus, tgUser } from './tgFixtures.test-util';

const api = vi.hoisted(() => ({
	getTgWebProxyConfig: vi.fn(),
	getWizardCapabilities: vi.fn(),
	verifyWizard: vi.fn(),
	tgWebProxyAction: vi.fn(),
	resetTgWebProxy: vi.fn(),
	retryTgWebProxyRecovery: vi.fn(),
	revealTgWebProxySecret: vi.fn(),
	updateTgWebProxyConfig: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));
const notify = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() }));
vi.mock('$lib/stores/notifications', () => ({ notifications: notify }));
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$lib/utils/qrSvg', () => ({ renderCrispQrDataUrl: vi.fn(async (u: string) => `data:${u}`) }));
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
vi.stubGlobal(
	'ResizeObserver',
	class {
		observe() {}
		unobserve() {}
		disconnect() {}
	},
);

import TgProxySection from './TgProxySection.svelte';

function caps() {
	api.getWizardCapabilities.mockResolvedValue({
		egress_options: [{ id: 'direct', kind: 'direct', name: 'WAN', iface: 'direct', available: true }],
		keendns: null,
	});
}

function mount(st: TgWebProxyStatus, cfg: TgWebProxyConfig | null = tgConfig()) {
	if (cfg) api.getTgWebProxyConfig.mockResolvedValue(cfg);
	else api.getTgWebProxyConfig.mockRejectedValue(new Error('config 500'));
	const props = { status: st, onrefresh: vi.fn() };
	const r = render(TgProxySection, { props });
	return { props, ...r };
}

/** Секция, у которой onrefresh перечитывает статус так, как это сделала бы страница. */
function mountLive(statusFn: () => TgWebProxyStatus, configFn: () => TgWebProxyConfig) {
	api.getTgWebProxyConfig.mockImplementation(async () => configFn());
	const props = { status: statusFn(), onrefresh: vi.fn() };
	const r = render(TgProxySection, { props });
	props.onrefresh.mockImplementation(async () => {
		await r.rerender({ status: statusFn() });
	});
	return props;
}

const heading = () => screen.findByRole('heading', { name: new RegExp(`^${m.servers_tg_section_title()}`) });
const row = (label: string) => screen.getByText(label, { selector: '.kv-label' }).closest('.kv-row') as HTMLElement;
const link = (name: string) => screen.getByRole('button', { name });

async function openUserMenu(name: string) {
	const tr = (await screen.findByText(name)).closest('tr')!;
	await fireEvent.click(within(tr).getByRole('button', { name: m.tunnels_row_menu() }));
}

beforeEach(() => {
	vi.clearAllMocks();
	clearServerVerification('tgwebproxy');
	h.wizard = null;
	h.checks = null;
	caps();
});
afterEach(() => cleanup());

describe('TgProxySection: плашки', () => {
	it('пока конфиг грузится — скелет', async () => {
		api.getTgWebProxyConfig.mockReturnValue(new Promise(() => {}));
		render(TgProxySection, { props: { status: tgStatus(), onrefresh: vi.fn() } });
		const busy = await screen.findByRole('status', { name: m.servers_tg_loading() });
		expect(busy.querySelector('.skeleton')).not.toBeNull();
	});

	it('не установлен — плашка и «Повторить»', async () => {
		const { props } = mount(tgStatus({ installed: false, running: false }));
		const plate = (await screen.findByText(m.servers_tg_not_installed_title())).closest('.kv-plate') as HTMLElement;
		await fireEvent.click(within(plate).getByRole('button', { name: m.common_retry() }));
		expect(props.onrefresh).toHaveBeenCalled();
	});

	it('не настроен — плашка, мастер сразу на Telegram, «Настройки вручную» — окно настроек', async () => {
		mount(
			tgStatus({ running: false, direct_online: false, webproxy_online: false }),
			tgConfig({ enabled: false, direct_host: '', public_hostname: '', endpoints: [] }),
		);
		const plate = (await screen.findByText(m.servers_tg_unconfigured_title())).closest('.kv-plate') as HTMLElement;
		expect(screen.queryByRole('heading', { name: new RegExp(`^${m.servers_tg_section_title()}`) })).toBeNull();
		await fireEvent.click(within(plate).getByRole('button', { name: m.servers_tg_setup_connection() }));
		expect(h.wizard).toMatchObject({ initialKind: 'tgwebproxy', open: true });
		await fireEvent.click(within(plate).getByRole('button', { name: m.servers_tg_manual_settings() }));
		expect(await screen.findByRole('dialog', { name: m.servers_tg_settings_title() })).toBeTruthy();
	});

	it('ошибка чтения конфига — плашка с текстом', async () => {
		mount(tgStatus(), null);
		expect(await screen.findByText('config 500')).toBeTruthy();
	});
});

describe('TgProxySection: раздел «Прокси»', () => {
	it('строки MTProto, Web-прокси, выход и проверка; ссылки раздела', async () => {
		mount(tgStatus({ web_proxies: [{ id: 'a', hostname: 'a.example', is_cdn: false }, { id: 'b', hostname: 'b.example', is_cdn: true }] }));
		const h2 = await heading();
		expect(within(h2).getByText(EXTERNAL_ACCESS_LABELS.statusRunning)).toBeTruthy();
		const mt = row(EXTERNAL_ACCESS_LABELS.telegramMtproto);
		expect(mt.textContent).toContain(m.servers_tg_row_available());
		expect(mt.textContent).toContain('tg.example.com:8443');
		expect(row(EXTERNAL_ACCESS_LABELS.telegramWeb).textContent).toContain(m.servers_tg_row_web_count({ n: 2 }));
		expect(row(m.servers_tg_row_egress()).textContent).toContain(formatShortEgressSummary(EXTERNAL_ACCESS_LABELS.egressDirect));
		expect(row(m.servers_tg_row_check()).textContent).toContain(m.servers_tg_check_never());
		for (const name of [
			m.servers_tg_settings_btn(),
			m.common_check(),
			m.servers_tg_link_egress(),
			m.common_stop(),
			m.common_restart(),
			m.server_reset_confirm_button(),
		]) {
			expect(link(name)).toBeTruthy();
		}
	});

	it('только MTProto (direct_fake_tls) — строки Web-прокси нет', async () => {
		mount(tgStatus(), tgConfig({ scenario: 'direct_fake_tls' }));
		await heading();
		expect(screen.queryByText(EXTERNAL_ACCESS_LABELS.telegramWeb, { selector: '.kv-label' })).toBeNull();
	});

	it('выключен в настройках, но процесс жив — «Частично работает» с причиной, не «Работает»', async () => {
		mount(tgStatus({ running: true, direct_online: false, webproxy_online: true }), tgConfig({ enabled: false }));
		const h2 = await heading();
		expect(within(h2).getByText(EXTERNAL_ACCESS_LABELS.statusPartial)).toBeTruthy();
		expect(within(h2).queryByText(EXTERNAL_ACCESS_LABELS.statusRunning)).toBeNull();
		expect(screen.getByText(m.servers_tg_partial_disabled_running())).toBeTruthy();
	});

	it('ошибка файрвола WAN и закрытый порт видны в строке MTProto', async () => {
		const v = mount(tgStatus(), tgConfig({ scenario: 'direct_fake_tls', direct_host: '' }));
		await heading();
		expect(row(EXTERNAL_ACCESS_LABELS.telegramMtproto).textContent).toContain(m.servers_tg_direct_wan_no_host({ port: 8443 }));
		v.unmount();
		mount(tgStatus({ direct_wan_error: 'xtables lock' }), tgConfig({ scenario: 'direct_fake_tls', direct_host: '' }));
		await heading();
		expect(screen.getByText(m.servers_tg_direct_wan_error({ error: 'xtables lock' }))).toBeTruthy();
	});

	it('«Проверить» — verifyWizard(tgwebproxy), итог в строке; «Подробнее» — окно проверки', async () => {
		api.verifyWizard.mockResolvedValue({
			kind: 'tgwebproxy',
			checked_at: '2026-12-20T10:00:00Z',
			state_fingerprint: 'fp',
			scope: 'router',
			overall_status: 'warning',
			checks: [],
		});
		mount(tgStatus());
		await heading();
		await fireEvent.click(link(m.common_check()));
		expect(api.verifyWizard).toHaveBeenCalledWith('tgwebproxy');
		await waitFor(() => expect(row(m.servers_tg_row_check()).textContent).toMatch(/есть замечания|warnings/));
		await fireEvent.click(within(row(m.servers_tg_row_check())).getByRole('button', { name: m.servers_tg_details() }));
		expect(await screen.findByRole('dialog', { name: m.servers_tg_check_title() })).toBeTruthy();
		expect(h.checks).toMatchObject({ kind: 'tgwebproxy' });
	});

	it('Остановить / Перезапустить — прежние tgWebProxyAction', async () => {
		api.tgWebProxyAction.mockResolvedValue(tgStatus({ running: false }));
		const { props } = mount(tgStatus());
		await heading();
		await fireEvent.click(link(m.common_stop()));
		expect(api.tgWebProxyAction).toHaveBeenCalledWith('stop');
		await waitFor(() => expect(props.onrefresh).toHaveBeenCalled());
		api.tgWebProxyAction.mockResolvedValue(tgStatus());
		await fireEvent.click(link(m.common_restart()));
		expect(api.tgWebProxyAction).toHaveBeenCalledWith('restart');
	});

	// Один домен не поднялся: сервер снимает running, но прокси отвечает.
	it('один из доменов не запустился — «Частично работает» с причиной, доступно «Остановить»', async () => {
		api.tgWebProxyAction.mockResolvedValue(tgStatus({ running: false }));
		mount(tgStatus({ running: false }));
		const h2 = await heading();
		expect(within(h2).getByText(EXTERNAL_ACCESS_LABELS.statusPartial)).toBeTruthy();
		expect(screen.getByText(m.servers_tg_partial_one_down())).toBeTruthy();
		await fireEvent.click(link(m.common_stop()));
		expect(api.tgWebProxyAction).toHaveBeenCalledWith('stop');
	});

	it('несколько вышестоящих — «+1 резерв» в строке; «Выход» открывает окно с каналами', async () => {
		const upstreams = [
			{ id: 'up-1', type: 'direct' as const, device: 'direct', weight: 10, enabled: true },
			{ id: 'up-2', type: 'socks5' as const, address: '127.0.0.1:1099', weight: 2, enabled: true },
		];
		mount(tgStatus(), tgConfig({ upstreams }));
		await heading();
		expect(row(m.servers_tg_row_egress()).textContent).toMatch(/\(\+1 (резерв|failover)\)/);
		await fireEvent.click(link(m.servers_tg_link_egress()));
		await screen.findByRole('dialog', { name: m.servers_tg_egress_title() });
		expect(screen.getByLabelText<HTMLInputElement>(m.tg_upstreams_socks_addr_label()).value).toBe('127.0.0.1:1099');
	});
	it('пояснения способов подключения — за «?» у строк MTProto и Web-прокси', async () => {
		mount(tgStatus());
		await heading();
		for (const [label, text] of [
			[EXTERNAL_ACCESS_LABELS.telegramMtproto, m.servers_tg_method_mtproto_desc()],
			[EXTERNAL_ACCESS_LABELS.telegramWeb, m.servers_tg_method_web_desc()],
		]) {
			await fireEvent.click(within(row(label)).getByRole('button', { name: m.ui_field_help_aria({ label }) }));
			expect((await screen.findByRole('tooltip')).textContent).toContain(text);
			await fireEvent.click(document.body);
		}
	});

	it('возможности не прочитались — текущий туннель не «недоступен» (неизвестно ≠ недоступно)', async () => {
		const cfg = tgConfig({ upstream_device: 'nwg1', upstreams: [{ id: 'up-1', type: 'direct', device: 'nwg1', weight: 10, enabled: true }] });
		api.getWizardCapabilities.mockResolvedValue({
			egress_options: [{ id: 'awg1', kind: 'interface', name: 'Office', iface: 'nwg1', available: false }],
			keendns: null,
		});
		const v = mount(tgStatus(), cfg);
		await heading();
		// Контроль: туннель, про который известно, что он лежит, помечен.
		expect(within(row(m.servers_tg_row_egress())).getByText(m.servers_tg_tunnel_unavailable())).toBeTruthy();
		v.unmount();
		api.getWizardCapabilities.mockRejectedValue(new Error('rci timeout'));
		mount(tgStatus(), cfg);
		await heading();
		expect(within(row(m.servers_tg_row_egress())).queryByText(m.servers_tg_tunnel_unavailable())).toBeNull();
	});

	it('подсказка servers.ingress во время первой загрузки не теряет список выходов', async () => {
		const cfg = tgConfig({ upstream_device: 'nwg1', upstreams: [{ id: 'up-1', type: 'direct', device: 'nwg1', weight: 10, enabled: true }] });
		let release!: (v: unknown) => void;
		api.getWizardCapabilities.mockReturnValue(new Promise((r) => (release = r)));
		mount(tgStatus(), cfg);
		await waitFor(() => expect(api.getWizardCapabilities).toHaveBeenCalled());
		invalidateResource('servers.ingress');
		await waitFor(() => expect(api.getTgWebProxyConfig.mock.calls.length).toBeGreaterThan(1));
		release({ egress_options: [{ id: 'awg1', kind: 'interface', name: 'Office', iface: 'nwg1', available: false }], keendns: null });
		await heading();
		await waitFor(() =>
			expect(within(row(m.servers_tg_row_egress())).getByText(m.servers_tg_tunnel_unavailable())).toBeTruthy(),
		);
	});

	it('окно «Выход» перечитывает список выходов при открытии', async () => {
		const cfg = tgConfig({ upstream_device: 'nwg1', upstreams: [{ id: 'up-1', type: 'direct', device: 'nwg1', weight: 10, enabled: true }] });
		const opts = (available: boolean) => ({
			egress_options: [{ id: 'awg1', kind: 'interface', name: 'Office', iface: 'nwg1', available }],
			keendns: null,
		});
		api.getWizardCapabilities.mockResolvedValue(opts(true));
		mount(tgStatus(), cfg);
		await heading();
		api.getWizardCapabilities.mockResolvedValue(opts(false));
		await fireEvent.click(link(m.servers_tg_link_egress()));
		const dialog = await screen.findByRole('dialog', { name: m.servers_tg_egress_title() });
		await waitFor(() => expect(within(dialog).getByText(m.servers_tg_egress_current_unavailable())).toBeTruthy());
	});

	it('окно «Выход» шлёт только каналы и основной интерфейс — без секрета и прочего конфига', async () => {
		const upstreams = [
			{ id: 'up-1', type: 'direct' as const, device: 'direct', weight: 10, enabled: true },
			{ id: 'up-2', type: 'socks5' as const, address: '127.0.0.1:1099', weight: 2, enabled: true },
		];
		api.updateTgWebProxyConfig.mockResolvedValue(undefined);
		mount(tgStatus(), tgConfig({ upstreams }));
		await heading();
		await fireEvent.click(link(m.servers_tg_link_egress()));
		const dialog = await screen.findByRole('dialog', { name: m.servers_tg_egress_title() });
		await fireEvent.input(within(dialog).getAllByLabelText(m.tg_upstreams_weight_label())[1], { target: { value: '5' } });
		await fireEvent.click(within(dialog).getByRole('button', { name: m.common_save() }));
		await waitFor(() => expect(api.updateTgWebProxyConfig).toHaveBeenCalledTimes(1));
		const sent = api.updateTgWebProxyConfig.mock.calls[0][0];
		expect(Object.keys(sent).sort()).toEqual(['upstream_device', 'upstreams']);
		expect(sent).toEqual({
			upstreams: [expect.objectContaining(upstreams[0]), expect.objectContaining({ ...upstreams[1], weight: 5 })],
			upstream_device: 'direct',
		});
	});
});

describe('TgProxySection: сброс', () => {
	it('опция KeenDNS выключена по умолчанию; включённая уходит в запрос, итоги — уведомлениями', async () => {
		api.resetTgWebProxy
			.mockResolvedValueOnce({ server: 'tgwebproxy', reset: true, dispatcher_reset: false })
			.mockResolvedValueOnce({
				server: 'tgwebproxy',
				reset: true,
				dispatcher_reset: false,
				keendns_deleted: ['tg'],
				keendns_skipped: ['shared (используется VLESS)'],
			});
		mount(tgStatus());
		await heading();

		await fireEvent.click(link(m.server_reset_confirm_button()));
		let dialog = await screen.findByRole('dialog', { name: m.server_reset_tg_modal_title() });
		expect(within(dialog).getByLabelText<HTMLInputElement>(m.server_reset_tg_keendns_label()).checked).toBe(false);
		await fireEvent.click(within(dialog).getByRole('button', { name: m.server_reset_confirm_button() }));
		await waitFor(() => expect(api.resetTgWebProxy).toHaveBeenCalledWith({ delete_keendns: false }));
		await waitFor(() => expect(screen.queryByRole('dialog', { name: m.server_reset_tg_modal_title() })).toBeNull());

		await fireEvent.click(link(m.server_reset_confirm_button()));
		dialog = await screen.findByRole('dialog', { name: m.server_reset_tg_modal_title() });
		const kd = within(dialog).getByLabelText<HTMLInputElement>(m.server_reset_tg_keendns_label());
		expect(kd.checked).toBe(false);
		await fireEvent.click(kd);
		await fireEvent.click(within(dialog).getByRole('button', { name: m.server_reset_confirm_button() }));
		await waitFor(() => expect(api.resetTgWebProxy).toHaveBeenLastCalledWith({ delete_keendns: true }));
		await waitFor(() => {
			expect(notify.info).toHaveBeenCalledWith(m.server_reset_keendns_deleted({ domains: 'tg' }));
			expect(notify.warning).toHaveBeenCalledWith(m.server_reset_keendns_skipped({ domains: 'shared (используется VLESS)' }));
		});
	});

	it('сбой сброса — окно остаётся с сообщением', async () => {
		api.resetTgWebProxy.mockRejectedValue(new Error('busy'));
		mount(tgStatus());
		await heading();
		await fireEvent.click(link(m.server_reset_confirm_button()));
		const dialog = await screen.findByRole('dialog', { name: m.server_reset_tg_modal_title() });
		await fireEvent.click(within(dialog).getByRole('button', { name: m.server_reset_confirm_button() }));
		expect((await within(dialog).findByRole('alert')).textContent).toContain('busy');
	});
});

describe('TgProxySection: пользователи', () => {
	it('удаление последнего пользователя — после подтверждения с пометкой «последний»', async () => {
		const u = tgUser({ id: 'default', remark: 'Основной' });
		api.tgWebProxyAction.mockResolvedValue(tgStatus({ users: [] }));
		mount(tgStatus({ users: [u] }), tgConfig({ users: [u] }));
		await openUserMenu('Основной');
		await fireEvent.click(screen.getByRole('menuitem', { name: m.common_delete() }));
		const dialog = await screen.findByRole('dialog', { name: m.tg_user_delete_confirm_title() });
		expect(within(dialog).getByText(m.tg_user_delete_confirm_last_note())).toBeTruthy();
		await fireEvent.click(within(dialog).getByRole('button', { name: m.tg_user_delete_confirm_action() }));
		expect(api.tgWebProxyAction).toHaveBeenCalledWith('delete_user', { user_id: 'default' });
	});

	it('«Переименовать» — окном, а не на месте', async () => {
		const u = tgUser();
		api.tgWebProxyAction.mockResolvedValue(tgStatus({ users: [{ ...u, remark: 'Папа' }] }));
		mount(tgStatus({ users: [u] }));
		await openUserMenu('Mom');
		await fireEvent.click(screen.getByRole('menuitem', { name: m.servers_tg_user_rename() }));
		const dialog = await screen.findByRole('dialog', { name: m.servers_tg_rename_user_title() });
		await fireEvent.input(within(dialog).getByLabelText(m.servers_tg_add_user_name_label()), { target: { value: 'Папа' } });
		await fireEvent.click(within(dialog).getByRole('button', { name: m.common_save() }));
		await waitFor(() => expect(api.tgWebProxyAction).toHaveBeenCalledWith('update_user', { user_id: 'u1', remark: 'Папа' }));
	});

	it('«Добавить пользователя» — окно создания', async () => {
		mount(tgStatus());
		await heading();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_tg_users_add() }));
		expect(await screen.findByRole('dialog', { name: m.servers_tg_add_user_title() })).toBeTruthy();
	});
});

describe('TgProxySection: ссылки и QR (жизненный цикл раскрытия)', () => {
	type U = TelegramUser;

	// Как бэкенд: 404 для неизвестного, 429 на повтор того же секрета в окне 5 с.
	function backend(initial: U[], secrets: Record<string, string>) {
		let users = [...initial];
		const revealed = new Map<string, number>();
		api.revealTgWebProxySecret.mockImplementation(async (id?: string) => {
			if (!id) throw new Error('test: UI must name the user');
			const u = users.find((x) => x.id === id);
			if (!u) throw new Error('telegram user not found');
			const key = id + ':' + secrets[id];
			const last = revealed.get(key);
			if (last !== undefined && Date.now() - last < 5000) throw new Error('Rate limit exceeded');
			revealed.set(key, Date.now());
			return tgReveal(id, secrets[id], u.remark);
		});
		api.tgWebProxyAction.mockImplementation(async (action: string, body?: Record<string, unknown>) => {
			const id = body?.user_id as string | undefined;
			if (action === 'delete_user') users = users.filter((x) => x.id !== id);
			if (action === 'update_user' && id && body?.regenerate_secret) secrets[id] = 'ab'.repeat(16);
			if (action === 'update_user' && id && typeof body?.secret === 'string') secrets[id] = body.secret;
			return tgStatus({ users: [...users] });
		});
		return mountLive(
			() => tgStatus({ users: [...users] }),
			() => tgConfig({ scenario: 'direct_fake_tls', users: [...users] }),
		);
	}

	const secretInput = () =>
		screen.findByRole<HTMLInputElement>('textbox', { name: /Хеш \/ базовый секрет|Hash \/ base secret/ });

	async function openLinks(name: string) {
		await openUserMenu(name);
		await fireEvent.click(screen.getByRole('menuitem', { name: m.servers_tg_menu_links() }));
	}

	async function closeLinks() {
		const dialog = await screen.findByRole('dialog', { name: m.servers_tg_reveal_title() });
		await fireEvent.click(within(dialog).getAllByRole('button', { name: m.common_close() })[0]);
		await waitFor(() => expect(screen.queryByRole('dialog', { name: m.servers_tg_reveal_title() })).toBeNull());
	}

	async function deleteUser(name: string) {
		await openUserMenu(name);
		await fireEvent.click(screen.getByRole('menuitem', { name: m.common_delete() }));
		const dialog = await screen.findByRole('dialog', { name: m.tg_user_delete_confirm_title() });
		await fireEvent.click(within(dialog).getByRole('button', { name: m.tg_user_delete_confirm_action() }));
	}

	it('правка и перегенерация секрета — прежние update_user', async () => {
		backend([tgUser({ id: 'u-a', remark: 'Alice' })], { 'u-a': '11'.repeat(16) });
		await openLinks('Alice');
		await waitFor(async () => expect((await secretInput()).value).toBe('11'.repeat(16)));
		await fireEvent.click(screen.getByRole('button', { name: m.tg_user_secret_generate() }));
		expect(api.tgWebProxyAction).toHaveBeenCalledWith('update_user', { user_id: 'u-a', regenerate_secret: true });
		await waitFor(async () => expect((await secretInput()).value).toBe('ab'.repeat(16)));
		const next = 'ffeeddccbbaa99887766554433221100';
		await fireEvent.input(await secretInput(), { target: { value: next } });
		await fireEvent.click(screen.getByRole('button', { name: m.tg_user_secret_save() }));
		expect(api.tgWebProxyAction).toHaveBeenCalledWith('update_user', { user_id: 'u-a', secret: next });
	});

	it('после перегенерации и смены пользователя — не прежний секрет из кэша', async () => {
		backend([tgUser({ id: 'u-a', remark: 'Alice' }), tgUser({ id: 'u-b', remark: 'Bob' })], {
			'u-a': '11'.repeat(16),
			'u-b': '22'.repeat(16),
		});
		await openLinks('Alice');
		await waitFor(async () => expect((await secretInput()).value).toBe('11'.repeat(16)));
		await fireEvent.click(screen.getByRole('button', { name: m.tg_user_secret_generate() }));
		await waitFor(async () => expect((await secretInput()).value).toBe('ab'.repeat(16)));

		const dialog = await screen.findByRole('dialog', { name: m.servers_tg_reveal_title() });
		await fireEvent.click(within(dialog).getByLabelText(m.servers_tg_reveal_user_label()));
		await fireEvent.click(screen.getByRole('option', { name: 'Bob' }));
		await waitFor(async () => expect((await secretInput()).value).toBe('22'.repeat(16)));
		await fireEvent.click(within(dialog).getByLabelText(m.servers_tg_reveal_user_label()));
		await fireEvent.click(screen.getByRole('option', { name: 'Alice' }));
		await waitFor(async () => expect((await secretInput()).value).toBe('ab'.repeat(16)));
	});

	it('закрыли, удалили выбранного, открыли другого — без запроса удалённого', async () => {
		backend([tgUser({ id: 'u-a', remark: 'Alice' }), tgUser({ id: 'u-b', remark: 'Bob' })], {
			'u-a': '11'.repeat(16),
			'u-b': '22'.repeat(16),
		});
		await openLinks('Alice');
		await waitFor(async () => expect((await secretInput()).value).toBe('11'.repeat(16)));
		await closeLinks();
		await deleteUser('Alice');
		await waitFor(() => expect(screen.queryByText('Alice')).toBeNull());
		api.revealTgWebProxySecret.mockClear();
		await openLinks('Bob');
		await waitFor(async () => expect((await secretInput()).value).toBe('22'.repeat(16)));
		expect(api.revealTgWebProxySecret).not.toHaveBeenCalledWith('u-a');
		expect(notify.error).not.toHaveBeenCalled();
	});

	it('удалили последнего — пустая плашка без ошибок раскрытия', async () => {
		backend([tgUser({ id: 'default', remark: 'Основной' })], { default: '33'.repeat(16) });
		await openLinks('Основной');
		await waitFor(async () => expect((await secretInput()).value).toBe('33'.repeat(16)));
		await closeLinks();
		api.revealTgWebProxySecret.mockClear();
		await deleteUser('Основной');
		expect(await screen.findByText(m.tg_users_empty())).toBeTruthy();
		expect(api.revealTgWebProxySecret).not.toHaveBeenCalled();
		expect(notify.error).not.toHaveBeenCalled();
	});

	it('повторное открытие сразу после закрытия берёт раскрытие из кэша, а не упирается в лимит', async () => {
		backend([tgUser({ id: 'u-a', remark: 'Alice' })], { 'u-a': '44'.repeat(16) });
		await openLinks('Alice');
		await waitFor(async () => expect((await secretInput()).value).toBe('44'.repeat(16)));
		await closeLinks();
		await openLinks('Alice');
		await waitFor(async () => expect((await secretInput()).value).toBe('44'.repeat(16)));
		expect(api.revealTgWebProxySecret).toHaveBeenCalledTimes(1);
		expect(notify.error).not.toHaveBeenCalled();
	});

	it('после окна повторного использования — новый запрос, а не вечный кэш', async () => {
		backend([tgUser({ id: 'u-a', remark: 'Alice' })], { 'u-a': '66'.repeat(16) });
		const realNow = Date.now.bind(Date);
		let shift = 0;
		const spy = vi.spyOn(Date, 'now').mockImplementation(() => realNow() + shift);
		try {
			await openLinks('Alice');
			await waitFor(async () => expect((await secretInput()).value).toBe('66'.repeat(16)));
			await closeLinks();
			shift = 6000;
			await openLinks('Alice');
			await waitFor(async () => expect((await secretInput()).value).toBe('66'.repeat(16)));
			expect(api.revealTgWebProxySecret).toHaveBeenCalledTimes(2);
			expect(notify.error).not.toHaveBeenCalled();
		} finally {
			spy.mockRestore();
		}
	});

	it('после перегенерации и повторного открытия — новый секрет', async () => {
		backend([tgUser({ id: 'u-a', remark: 'Alice' })], { 'u-a': '55'.repeat(16) });
		await openLinks('Alice');
		await waitFor(async () => expect((await secretInput()).value).toBe('55'.repeat(16)));
		await fireEvent.click(screen.getByRole('button', { name: m.tg_user_secret_generate() }));
		await waitFor(async () => expect((await secretInput()).value).toBe('ab'.repeat(16)));
		await closeLinks();
		await openLinks('Alice');
		await waitFor(async () => expect((await secretInput()).value).toBe('ab'.repeat(16)));
		expect(notify.error).not.toHaveBeenCalled();
	});

	it('очистка кэша сканеров не забывает раскрытые ссылки — повторное открытие без запроса и без лимита', async () => {
		backend([tgUser({ id: 'u-a', remark: 'Alice' })], { 'u-a': '77'.repeat(16) });
		await openLinks('Alice');
		await waitFor(async () => expect((await secretInput()).value).toBe('77'.repeat(16)));
		await closeLinks();
		await fireEvent.click(link(m.servers_tg_settings_btn()));
		await fireEvent.click(await screen.findByRole('button', { name: m.servers_tg_clear_cache_btn() }));
		const confirm = await screen.findByRole('dialog', { name: m.servers_tg_clear_cache_title() });
		await fireEvent.click(within(confirm).getByRole('button', { name: m.servers_tg_clear_cache_confirm() }));
		await waitFor(() => expect(api.tgWebProxyAction).toHaveBeenCalledWith('clear_scanner_cache'));
		await waitFor(() => expect(screen.queryByRole('dialog', { name: m.servers_tg_clear_cache_title() })).toBeNull());
		await fireEvent.click(screen.getByRole('button', { name: m.common_cancel() }));
		await openLinks('Alice');
		await waitFor(async () => expect((await secretInput()).value).toBe('77'.repeat(16)));
		expect(api.revealTgWebProxySecret).toHaveBeenCalledTimes(1);
		expect(notify.error).not.toHaveBeenCalled();
	});
});

describe('TgProxySection: восстановление', () => {
	const recoveryStatus = (over: Partial<TgWebProxyStatus> = {}) =>
		tgStatus({
			running: false,
			direct_online: false,
			webproxy_online: false,
			raw_online: false,
			recovery_required: true,
			last_startup_error: 'transaction failed: rollback_failed',
			...over,
		});
	const plate = () =>
		screen.getByText(m.servers_tg_recovery_title(), { selector: '.kv-plate b' }).closest('.kv-plate') as HTMLElement;

	it('настроен: плашка с причиной и сбросом; состояние — «Нужно восстановление», не «Остановлен»', async () => {
		api.resetTgWebProxy.mockResolvedValue({ server: 'tgwebproxy', reset: true, dispatcher_reset: false });
		mount(recoveryStatus());
		const h2 = await heading();
		expect(within(h2).getByText(m.servers_tg_recovery_title())).toBeTruthy();
		expect(within(h2).queryByText(EXTERNAL_ACCESS_LABELS.statusStopped)).toBeNull();
		expect(within(plate()).getByText('transaction failed: rollback_failed')).toBeTruthy();
		await fireEvent.click(within(plate()).getByRole('button', { name: m.server_reset_confirm_button() }));
		expect(await screen.findByRole('dialog', { name: m.server_reset_tg_modal_title() })).toBeTruthy();
	});

	it('«Повторить восстановление» — без сброса; успех перечитывает статус', async () => {
		api.retryTgWebProxyRecovery.mockResolvedValue(tgStatus());
		const { props } = mount(recoveryStatus());
		await heading();
		const buttons = within(plate()).getAllByRole('button');
		expect(buttons.map((b) => b.textContent?.trim())).toEqual([
			m.servers_tg_recovery_retry(),
			m.server_reset_confirm_button(),
		]);
		props.onrefresh.mockClear();
		await fireEvent.click(buttons[0]);
		await waitFor(() => expect(notify.success).toHaveBeenCalledWith(m.servers_tg_recovery_retry_done()));
		expect(api.retryTgWebProxyRecovery).toHaveBeenCalledTimes(1);
		expect(api.resetTgWebProxy).not.toHaveBeenCalled();
		expect(props.onrefresh).toHaveBeenCalled();
	});

	it('«Повторить восстановление» не помогло — ошибка, статус перечитан, сброс на месте', async () => {
		api.retryTgWebProxyRecovery.mockRejectedValue(
			Object.assign(new Error('reconcile failed'), { body: { code: 'RECOVERY_REQUIRED' } }),
		);
		const { props } = mount(recoveryStatus());
		await heading();
		props.onrefresh.mockClear();
		await fireEvent.click(within(plate()).getByRole('button', { name: m.servers_tg_recovery_retry() }));
		await waitFor(() => expect(notify.error).toHaveBeenCalledWith(m.servers_tg_recovery_retry_failed()));
		expect(props.onrefresh).toHaveBeenCalled();
		expect(within(plate()).getByRole('button', { name: m.server_reset_confirm_button() })).toBeTruthy();
	});

	it('не настроен (стартовое восстановление) — плашка всё равно есть; без причины — общий текст', async () => {
		mount(
			recoveryStatus({ last_startup_error: undefined }),
			tgConfig({ enabled: false, direct_host: '', public_hostname: '', endpoints: [] }),
		);
		await screen.findByText(m.servers_tg_unconfigured_title());
		expect(within(plate()).getByText(m.servers_tg_recovery_desc())).toBeTruthy();
	});

	it('конфиг не прочитался — плашка восстановления всё равно есть', async () => {
		mount(recoveryStatus(), null);
		await screen.findByText(new RegExp(`^${m.servers_tg_load_error()}`));
		expect(within(plate()).getByRole('button', { name: m.server_reset_confirm_button() })).toBeTruthy();
	});

	it('без recovery_required плашки нет', async () => {
		mount(tgStatus());
		await heading();
		expect(screen.queryByText(m.servers_tg_recovery_title())).toBeNull();
	});
});
