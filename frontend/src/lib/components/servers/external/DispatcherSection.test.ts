// Раздел «Домены внешнего доступа» (CDN-диспетчер): состояние порта, сводка
// и окно правки узлов. Сценарии перенесены из CDNDispatcherCard.test.ts.
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import tableSource from '$lib/components/tunnels/table/TunnelTable.svelte?raw';
import { phoneBlock, phoneHidden, ruleFor } from '$lib/test-utils/cssRules';
import type { CDNDispatcherConfig } from '$lib/types';
import { notifications } from '$lib/stores/notifications';

const api = vi.hoisted(() => ({
	getDispatcherConfig: vi.fn<() => Promise<CDNDispatcherConfig>>(),
	updateDispatcherConfig: vi.fn<(cfg: CDNDispatcherConfig) => Promise<CDNDispatcherConfig>>(),
}));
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

import DispatcherSection from './DispatcherSection.svelte';

function cfg(over: Partial<CDNDispatcherConfig> = {}): CDNDispatcherConfig {
	return {
		enabled: true,
		running: true,
		listen_addr: ':9009',
		xray_target: 'http://127.0.0.1:9008',
		tg_target: 'http://127.0.0.1:8085',
		routes: [
			{ id: 'r1', domain: 'cdn.example.com', description: 'Main', route_xray: true, route_telegram: false, enabled: true },
		],
		default_action: '404',
		...over,
	};
}

function mount(config = cfg()) {
	const props = { config, onsaved: vi.fn(), onrefresh: vi.fn() };
	render(DispatcherSection, { props });
	return props;
}

const button = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });
const dialog = () => screen.getByRole('dialog');

async function openEditor() {
	await fireEvent.click(button(m.servers_ext_dispatcher_configure()));
	await screen.findByRole('dialog');
}

beforeEach(() => vi.clearAllMocks());
afterEach(() => cleanup());

describe('DispatcherSection: состояние', () => {
	it('остановлен — плашка «остановлен» и подсказка о закрытом порте', () => {
		mount(cfg({ enabled: false, running: false, routes: [], default_action: 'reject' }));
		expect(screen.getByTestId('dispatcher-status-badge')).toHaveTextContent(
			m.servers_dispatcher_status_stopped({ port: '9009' }),
		);
		expect(screen.getByTestId('dispatcher-status-note')).toHaveTextContent(
			m.servers_dispatcher_stopped_hint({ port: '9009' }),
		);
	});

	it('запущен — порт из listen_addr в плашке и подсказке', () => {
		mount(cfg({ listen_addr: '127.0.0.1:9443' }));
		expect(screen.getByTestId('dispatcher-status-badge')).toHaveTextContent(
			m.servers_dispatcher_status_running({ port: '9443' }),
		);
		expect(screen.getByTestId('dispatcher-status-note')).toHaveTextContent(
			m.servers_dispatcher_running_hint({ port: '9443' }),
		);
	});

	it('сводка: порт, число доменов, действие для неизвестных', () => {
		mount();
		const row = (label: string) => screen.getByText(label).closest('.kv-row')!;
		expect(row(m.servers_ext_dispatcher_port())).toHaveTextContent('9009');
		expect(row(m.servers_ext_dispatcher_domains())).toHaveTextContent('1');
		expect(row(m.servers_ext_dispatcher_default_action())).toHaveTextContent(m.servers_cdn_default_action_404());
	});
});

describe('DispatcherSection: окно доменов', () => {
	it('телефон: сервисы домена видны в раскладке, без разрыва строки', async () => {
		mount();
		await openEditor();
		const tr = within(dialog()).getByText('cdn.example.com').closest('tr')!;
		const td = within(tr).getByText('VLESS (XHTTP)').closest('td')!;
		expect(phoneHidden(tableSource, tr)).not.toContain(td);
		expect(ruleFor(phoneBlock(tableSource), '.col-phone', td)).toMatch(/nowrap/);
	});

	it('без правок «Сохранить» закрывает окно без запроса', async () => {
		const props = mount();
		await openEditor();
		await fireEvent.click(within(dialog()).getByRole('button', { name: m.common_save() }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(api.updateDispatcherConfig).not.toHaveBeenCalled();
		expect(props.onsaved).not.toHaveBeenCalled();
	});

	// Мутация: показывать успех при предупреждении.
	it('домены сохранены, а Telegram-домены нет — предупреждение, не успех', async () => {
		api.getDispatcherConfig.mockResolvedValue(cfg());
		api.updateDispatcherConfig.mockImplementation(async (c) => ({ ...c, warning: 'домены Telegram не обновлены' }));
		const props = mount();
		await openEditor();
		await fireEvent.click(within(dialog()).getByRole('checkbox', { name: 'cdn.example.com' }));
		await fireEvent.click(within(dialog()).getByRole('button', { name: m.common_save() }));
		await waitFor(() => expect(notifications.warning).toHaveBeenCalledWith('домены Telegram не обновлены'));
		expect(notifications.success).not.toHaveBeenCalled();
		expect(props.onsaved).toHaveBeenCalled();
	});

	it('правка ложится на свежее чтение: чужие поля не откатываются', async () => {
		api.getDispatcherConfig.mockResolvedValue(cfg({ listen_addr: ':9010', default_action: 'reject' }));
		api.updateDispatcherConfig.mockImplementation(async (c) => c);
		mount();
		await openEditor();
		await fireEvent.click(within(dialog()).getByRole('checkbox', { name: 'cdn.example.com' }));
		await fireEvent.click(within(dialog()).getByRole('button', { name: m.common_save() }));
		await waitFor(() => expect(api.updateDispatcherConfig).toHaveBeenCalled());
		const sent = api.updateDispatcherConfig.mock.calls[0][0];
		expect(sent.listen_addr).toBe(':9010');
		// Действие не меняли — остаётся то, что на роутере сейчас.
		expect(sent.default_action).toBe('reject');
		expect(sent.routes?.[0].enabled).toBe(false);
		expect(notifications.success).toHaveBeenCalledWith(m.servers_cdn_saved());
	});

	// Мутации: слать правленые маршруты; брать tg_target из свежего чтения.
	it('правка маршрутов уходит с маршрутами и адресом Telegram, какими их открыли', async () => {
		api.getDispatcherConfig.mockResolvedValue(cfg({ tg_target: 'http://127.0.0.1:18500', routes: [] }));
		api.updateDispatcherConfig.mockImplementation(async (c) => c);
		mount();
		await openEditor();
		await fireEvent.click(within(dialog()).getByRole('checkbox', { name: 'cdn.example.com' }));
		await fireEvent.click(within(dialog()).getByRole('button', { name: m.common_save() }));
		await waitFor(() => expect(api.updateDispatcherConfig).toHaveBeenCalled());
		const sent = api.updateDispatcherConfig.mock.calls[0][0];
		expect(sent.expected_routes).toEqual(cfg().routes);
		expect(sent.tg_target).toBe('http://127.0.0.1:8085');
	});

	// Мутации: не слать expected_routes; сверять с маршрутами, какими их открыли.
	it('сменили только ответ по умолчанию — маршруты уходят со сверкой с прочитанными сейчас', async () => {
		const fresh = [{ ...cfg().routes[0], domain: 'new.example.com' }];
		api.getDispatcherConfig.mockResolvedValue(cfg({ routes: fresh }));
		api.updateDispatcherConfig.mockImplementation(async (c) => c);
		mount();
		await openEditor();
		await fireEvent.click(within(dialog()).getByLabelText(m.servers_ext_dispatcher_default_action()));
		await fireEvent.click(await screen.findByRole('option', { name: m.servers_cdn_default_action_reject() }));
		await fireEvent.click(within(dialog()).getByRole('button', { name: m.common_save() }));
		await waitFor(() => expect(api.updateDispatcherConfig).toHaveBeenCalled());
		expect(api.updateDispatcherConfig.mock.calls[0][0]).toMatchObject({ default_action: 'reject', routes: fresh, expected_routes: fresh });
	});

	// Мутации: не перечитывать после 409; слать в expected_routes прежние маршруты.
	it('маршруты сменили без нас — окно открыто, маршруты свежие, вторая запись сверяется с ними', async () => {
		const fresh = [{ ...cfg().routes[0], domain: 'new.example.com' }];
		api.getDispatcherConfig.mockResolvedValue(cfg({ routes: fresh }));
		api.updateDispatcherConfig
			.mockRejectedValueOnce(Object.assign(new Error('raw'), { status: 409, body: { code: 'ROUTES_CHANGED' } }))
			.mockImplementation(async (c) => c);
		const props = mount();
		await openEditor();
		const save = () => fireEvent.click(within(dialog()).getByRole('button', { name: m.common_save() }));
		await fireEvent.click(within(dialog()).getByRole('checkbox', { name: 'cdn.example.com' }));
		await save();
		expect(await within(dialog()).findByRole('alert')).toHaveTextContent(m.servers_cdn_routes_changed());
		expect(within(dialog()).queryByText('cdn.example.com')).toBeNull();
		expect(props.onsaved).toHaveBeenCalled();

		await fireEvent.click(within(dialog()).getByRole('checkbox', { name: 'new.example.com' }));
		await save();
		await waitFor(() => expect(api.updateDispatcherConfig).toHaveBeenCalledTimes(2));
		expect(api.updateDispatcherConfig.mock.calls[1][0]).toMatchObject({
			routes: [{ ...fresh[0], enabled: false }],
			expected_routes: fresh,
		});
	});

	it('сбой записи — окно открыто, причина видна', async () => {
		api.getDispatcherConfig.mockResolvedValue(cfg());
		api.updateDispatcherConfig.mockRejectedValue(new Error('порт занят'));
		const props = mount();
		await openEditor();
		await fireEvent.click(within(dialog()).getByRole('checkbox', { name: 'cdn.example.com' }));
		await fireEvent.click(within(dialog()).getByRole('button', { name: m.common_save() }));
		expect(await within(dialog()).findByRole('alert')).toHaveTextContent('порт занят');
		expect(props.onsaved).not.toHaveBeenCalled();
	});

	it('окно домена: переключатели вровень с полями, без места под спиннер', async () => {
		mount();
		await openEditor();
		await fireEvent.click(within(dialog()).getByRole('button', { name: m.servers_cdn_add_route() }));
		const editor = await screen.findByRole('dialog', { name: m.servers_cdn_modal_add_title() });
		expect(within(editor).getByLabelText(m.servers_cdn_field_enabled())).toBeTruthy();
		expect(editor.querySelector('.toggle-spinner-slot')).toBeNull();
	});

	it('новый домен: пустой, с протоколом и повтор отклоняются; верный попадает в список', async () => {
		mount();
		await openEditor();
		await fireEvent.click(within(dialog()).getByRole('button', { name: m.servers_cdn_add_route() }));
		const editor = await screen.findByRole('dialog', { name: m.servers_cdn_modal_add_title() });
		const domain = within(editor).getByLabelText(m.servers_cdn_field_domain(), { exact: false });
		const add = within(editor).getByRole('button', { name: m.common_add() });

		await fireEvent.click(add);
		expect(within(editor).getByText(m.servers_cdn_domain_error_empty())).toBeTruthy();
		await fireEvent.input(domain, { target: { value: 'https://x.example.com' } });
		await fireEvent.click(add);
		expect(within(editor).getByText(m.servers_cdn_domain_error_fqdn())).toBeTruthy();
		await fireEvent.input(domain, { target: { value: 'CDN.example.com' } });
		await fireEvent.click(add);
		expect(within(editor).getByText(m.servers_cdn_domain_error_duplicate())).toBeTruthy();
		await fireEvent.input(domain, { target: { value: 'Edge.Example.com ' } });
		await fireEvent.click(add);
		await waitFor(() => expect(screen.queryByRole('dialog', { name: m.servers_cdn_modal_add_title() })).toBeNull());
		expect(within(dialog()).getByText('edge.example.com')).toBeTruthy();
	});

	it('справка окна — реальный порт диспетчера, не 9009', async () => {
		mount(cfg({ listen_addr: ':9443' }));
		await openEditor();
		expect(within(dialog()).getByText(m.servers_cdn_info_title({ port: '9443' }))).toBeTruthy();
		expect(within(dialog()).getByText(m.servers_cdn_info_intro({ port: '9443' }), { exact: false })).toBeTruthy();
	});

	it('правка узла без смены домена проходит, даже если повтор уже был на роутере', async () => {
		const dup = { id: 'd2', domain: 'cdn.example.com', description: 'копия', route_xray: true, route_telegram: false, enabled: true };
		mount(cfg({ routes: [...(cfg().routes ?? []), dup] }));
		await openEditor();
		const rowsBefore = within(dialog()).getAllByText('cdn.example.com').length;
		await fireEvent.click(within(dialog()).getAllByText('cdn.example.com')[1]);
		const editor = await screen.findByRole('dialog', { name: m.servers_cdn_modal_edit_title() });
		await fireEvent.input(within(editor).getByLabelText(m.servers_cdn_field_description(), { exact: false }), { target: { value: 'правка' } });
		const domain = within(editor).getByLabelText(m.servers_cdn_field_domain(), { exact: false });
		await fireEvent.input(domain, { target: { value: 'CDN.example.com' } });
		await fireEvent.click(within(editor).getByRole('button', { name: m.common_apply() }));
		expect(within(editor).queryByText(m.servers_cdn_domain_error_duplicate())).toBeNull();
		await waitFor(() => expect(screen.queryByRole('dialog', { name: m.servers_cdn_modal_edit_title() })).toBeNull());
		expect(within(dialog()).getAllByText('cdn.example.com').length).toBe(rowsBefore);
		expect(within(dialog()).getByText('правка')).toBeTruthy();
	});
});
