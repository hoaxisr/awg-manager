// Карточка туннеля PhobosWG: параметры компонента на «Маскировке», одна кнопка на обе части, причины.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { Tunnel } from '$lib/api/tunnels';
import { tunnel } from '$lib/test-utils/tunnel';
import { moduleRow, Refusal, router, row, state } from '$lib/components/tunnels/phobos/router.test-helper';

const h = await vi.hoisted(async () => {
	const { writable } = await import('svelte/store');
	return {
		list: writable({ data: null as unknown, status: 'fresh', error: null }),
		success: vi.fn(),
		error: vi.fn(),
	};
});
vi.mock('$lib/stores/tunnels', async () => {
	const { get } = await import('svelte/store');
	return { tunnels: { subscribe: h.list.subscribe, peek: () => get(h.list), refetch: async () => {} } };
});
vi.mock('$lib/api/events', async () => (await import('$lib/stores/fakeStream')).eventsMock);
vi.mock('$lib/stores/notifications', () => ({ notifications: { success: h.success, error: h.error, warning: vi.fn() } }));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), replaceState: vi.fn(), beforeNavigate: vi.fn() }));
vi.mock('$app/stores', async () => {
	const { writable } = await import('svelte/store');
	return { page: writable({ params: { id: 't-aaaaaa' }, url: new URL('http://localhost/tunnels/t-aaaaaa') }) };
});

import { phobosState } from '$lib/components/tunnels/phobos/state.svelte';
import { modules } from '$lib/stores/modules';
import Page from './+page.svelte';

const STATE = 'GET /api/m/phobos/state';
const CORE = 'PUT /api/tunnels/t-aaaaaa';
const MODULE = 'PUT /api/m/phobos/tunnels/t-aaaaaa';

const own = (over: Partial<Tunnel> = {}) =>
	tunnel({
		id: 't-aaaaaa',
		name: 'Дом',
		createdBy: 'phobos',
		relayPort: 13255,
		peer: { publicKey: 'k', endpoint: 'vpn.example.net:51824', allowedIps: ['0.0.0.0/0'], persistentKeepalive: '25' },
		interface: { ...tunnel().interface, addresses: ['10.0.0.2/32'] },
		check: { settings: { enabled: true, method: 'http', target: '', intervalSec: 45, failThreshold: 3, excludeColos: [] }, state: 'ok', fails: 0, target: '' },
		...over,
	});

function open({ t = own(), data = state([row()]), module = moduleRow(), answers = {} } = {}) {
	const api = router({
		'GET /api/modules': [module],
		[STATE]: data,
		[CORE]: undefined,
		[MODULE]: undefined,
		...answers,
	});
	modules.applyMutationResponse([module]);
	phobosState.applyMutationResponse(data as never);
	h.list.set({ data: [t], status: 'fresh', error: null });
	return { api, ...render(Page) };
}

const tab = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
const masking = () => tab(m.tunnel_detail_tab_obfuscation());
const type = (label: string, value: string) => fireEvent.input(screen.getByLabelText(label), { target: { value } });
const save = () => fireEvent.click(screen.getByRole('button', { name: 'Сохранить' }));

beforeEach(() => vi.clearAllMocks());

describe('карточка туннеля PhobosWG', () => {
	// Мутации: ключ не очищать после сохранения; `.conf` и замену показывать → красный.
	it('форма компонента вместо AWG; ключ уходит один раз и на странице не остаётся', async () => {
		const p = open();
		expect(screen.queryByRole('button', { name: m.tunnels_replace() })).toBeNull();
		expect(screen.queryByRole('button', { name: m.tunnels_menu_conf() })).toBeNull();
		await masking();
		await screen.findByText(m.m_phobos_engine_credit({ version: '1.5.0' }));
		await type(m.m_phobos_key(), 'secret-key');
		await save();
		await waitFor(() => expect(h.success).toHaveBeenCalled());
		expect(p.api.calls(MODULE)[0].body).toEqual({
			server: 'vpn.example.net:51824',
			relayPort: 13255,
			key: 'secret-key',
			masking: 'STUN',
			idleTimeout: null,
			inTimeout: null,
			maxDummy: null,
			obfuscateBytes: null,
			mediaPt: null,
			mediaSsrc: null,
			mediaClock: null,
		});
		// Правили только компонент: записи туннеля правка не касается.
		expect(p.api.calls(CORE)).toEqual([]);
		expect(screen.getByLabelText<HTMLInputElement>(m.m_phobos_key()).value).toBe('');
		expect(document.body.innerHTML).not.toContain('secret-key');
	});

	// Мутации: не сказать, что туннель сохранён; сбросить правки компонента; отказ не у поля → красный.
	it('туннель сохранён, компонент отказал: сказано, что не сохранено, правки на месте', async () => {
		const p = open({ answers: { [MODULE]: new Refusal(400, 'phobos.config_invalid', { field: 'maxDummy' }) } });
		await type('Название туннеля', 'Дача');
		await masking();
		await fireEvent.click(screen.getByRole('button', { name: m.m_more_show() }));
		await type(m.m_phobos_dummy(), '4000');
		await save();
		const reason = m.m_phobos_range({ min: 0, max: 1024 });
		await screen.findByText(m.m_phobos_saved_tunnel_only({ reason }));
		expect(screen.getByText(reason)).toBeTruthy();
		expect(screen.getByLabelText<HTMLInputElement>(m.m_phobos_dummy()).value).toBe('4000');
		expect(p.api.calls('PUT').map((s) => s.call)).toEqual([CORE, MODULE]);
		expect(h.success).not.toHaveBeenCalled();
		// Повтор шлёт только несохранённое.
		await save();
		await waitFor(() => expect(p.api.calls(MODULE)).toHaveLength(2));
		expect(p.api.calls(CORE)).toHaveLength(1);
	});

	// Мутация: незнакомый код → пустая строка → красный.
	it('незнакомый reasonCode — общий текст, «Запустить» зовёт компонент', async () => {
		const p = open({
			t: own({ state: 'starting' }),
			data: state([row({ state: 'error', reason: 'E новая беда', reasonCode: 'phobos.from_the_future' })]),
			answers: { 'POST /api/m/phobos/tunnels/t-aaaaaa/start': undefined },
		});
		await screen.findByText(m.m_phobos_cause_unknown());
		// Мутация: состояние наверху карточки из ядра, а не как в списке → красный.
		expect(screen.getByText(m.tunnel_state_error())).toBeTruthy();
		expect(screen.queryByText(m.tunnel_state_connecting())).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: m.m_phobos_start() }));
		await waitFor(() => expect(p.api.calls('/start')).toHaveLength(1));
	});

	// Мутация: не показывать плашку движка → красный.
	it('движок не скачан — причина по коду и «Скачать заново»', async () => {
		const p = open({
			data: state([row({ state: 'no_engine' })], { state: 'missing', reasonCode: 'phobos.no_space' }),
			answers: { 'POST /api/m/phobos/engine/download': undefined },
		});
		await screen.findByText(m.m_phobos_engine_missing_text({ reason: m.m_phobos_cause_no_space() }));
		await fireEvent.click(screen.getByRole('button', { name: m.m_phobos_download_again() }));
		await waitFor(() => expect(p.api.calls('/engine/download')).toHaveLength(1));
	});

	// Мутации: спрашивать состояние у выключенного компонента; вторая плашка на вкладке → красный.
	it('компонент не работает — плашка, запроса состояния нет', async () => {
		const p = open({ module: moduleRow('failed') });
		await masking();
		expect(screen.getAllByText(m.m_phobos_component_down())).toHaveLength(1);
		expect(p.api.calls('/api/m/phobos')).toEqual([]);
	});

	// Мутация: `isPhobos` отвечает «да» любому → красный.
	it('обычный туннель — ни формы PhobosWG, ни запроса к компоненту', async () => {
		const p = open({ t: own({ createdBy: undefined, relayPort: undefined }) });
		await masking();
		expect(screen.queryByText(m.m_phobos_key_keep())).toBeNull();
		expect(p.api.calls('/api/m/phobos')).toEqual([]);
	});
});
