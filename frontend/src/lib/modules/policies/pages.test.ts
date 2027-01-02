import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';

vi.mock('$app/stores', async () => (await import('$lib/test-utils/kitStores')).pageAt('http://router/policies'));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), beforeNavigate: vi.fn() }));

import { goto } from '$app/navigation';
import { invalidateResource } from '$lib/stores/storeRegistry';
import { moduleFetch } from '$lib/test-utils/moduleFetch.test-helper';
import PoliciesPage from './PoliciesPage.svelte';
import PolicyPage from './PolicyPage.svelte';
import type { Policy, State } from './types';

const PHONE = '02:00:5e:10:00:01';
const TV = '02:00:5e:10:00:02';
const NEW = '02:00:5e:10:00:03';

const policy = (over: Partial<Policy> = {}): Policy => ({
	name: 'Policy0',
	title: 'VPN',
	standard: true,
	standalone: false,
	rev: 'r1',
	exits: [
		{ interface: 'Wireguard0', held: false },
		{ interface: 'Wireguard1', held: true },
		{ interface: 'PPPoE0', held: false },
	],
	devices: [PHONE],
	segments: [],
	...over,
});

const state = (...policies: Policy[]): State => ({
	policies,
	connections: [
		{ interface: 'Wireguard0', title: 'Германия', owner: { kind: 'tunnel', id: 't-1' }, up: true },
		{ interface: 'Wireguard1', title: 'Нидерланды', owner: { kind: 'tunnel', id: 't-2' }, up: false },
		{ interface: 'PPPoE0', title: 'Провайдер', owner: { kind: 'router' }, up: true },
		{ interface: 'OpkgTun0', title: 'Shoes', owner: { kind: 'module', name: 'shoes', title: { ru: 'Маршрутизация и прокси (Shoes)', en: 'Routing and proxies (Shoes)' } }, up: false },
	],
	devices: [
		{ mac: PHONE, name: 'Телефон', address: '192.168.1.40', online: true, registered: true, policy: 'Policy0' },
		{ mac: TV, name: 'Телевизор', address: '192.168.1.50', online: true, registered: true, policy: 'Policy1' },
		{ mac: NEW, name: '', address: '192.168.1.88', online: false, registered: false },
	],
	segments: {},
	inRules: {},
});

beforeEach(() => vi.useFakeTimers());
afterEach(() => {
	cleanup();
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

const wait = () => vi.advanceTimersByTimeAsync(0);
async function click(name: string | RegExp, within_: ReturnType<typeof within> | typeof screen = screen) {
	await fireEvent.click(within_.getByRole('button', { name }));
	await wait();
}
const body = () => document.body.textContent!.replace(/\s+/g, ' ');

async function open(...policies: Policy[]) {
	const server = moduleFetch('policies', { '/state': state(...(policies.length ? policies : [policy()])) });
	render(PolicyPage, { name: (policies[0] ?? policy()).name });
	await wait();
	// Принятая правка отвечает политикой.
	const kept: [number, unknown] = [200, policies[0] ?? policy()];
	server.replies['PUT /policies/Policy0'] = [kept, kept];
	return server;
}
const PUT = 'PUT /policies/Policy0';
const name = () => screen.getByLabelText<HTMLInputElement>('Название');
const type = async (value: string) => {
	await fireEvent.input(name(), { target: { value } });
	await wait();
};

describe('список политик', () => {
	it('цепочка без удержанных, пометки; у чужой политики меню нет', async () => {
		moduleFetch('policies', {
			'/state': { ...state(policy(), policy({ name: 'germany-vpn', title: 'germany-vpn', standard: false, devices: [], exits: [] })), inRules: { Policy0: ['firc'] } },
		});
		render(PoliciesPage);
		await wait();
		const row = (title: string) => screen.getByRole('link', { name: title }).closest('tr')!;
		const own = row('VPN').textContent!.replace(/\s+/g, ' ');
		for (const text of ['Германия → Провайдер', 'Нидерланды вернётся сам', 'нет связи: 1', 'в правилах FIRC', '1 устройство']) expect(own).toContain(text);
		expect(within(row('germany-vpn')).queryByRole('button')).toBeNull();
		expect(row('germany-vpn').textContent).toContain('создана не в Keenetic');
		expect(body()).toContain('Политик: 2. Устройств в них: 1.');
	});
});

describe('создание', () => {
	it('название уходит без краёв, открывается страница новой политики', async () => {
		const server = moduleFetch('policies', { '/state': state() });
		server.replies['POST /policies'] = [[201, { name: 'Policy3' }]];
		render(PoliciesPage);
		await wait();
		await click('Создать политику');
		await fireEvent.input(name(), { target: { value: ' Дети и гости ' } });
		await click('Создать', within(screen.getByRole('dialog')));
		expect(server.sent).toEqual([['POST', '/policies', { description: 'Дети и гости' }]]);
		expect(vi.mocked(goto)).toHaveBeenCalledWith('/policies/Policy3');
	});
});

describe('выходы', () => {
	it('порядок уходит полным списком, удержанный — на своём месте', async () => {
		const server = await open();
		expect(body()).toContain('вернётся на это место сам');
		await click('Выше: Провайдер');
		expect(server.sent).toEqual([['PUT', '/policies/Policy0', { rev: 'r1', exits: ['Wireguard0', 'PPPoE0', 'Wireguard1'] }]]);
	});

	it('последний выход у политики с устройствами снимается только после согласия', async () => {
		const server = await open(policy({ exits: [{ interface: 'PPPoE0', held: false }] }));
		await click('Убрать выход «Провайдер»');
		expect(server.sent).toEqual([]);
		const dialog = within(screen.getByRole('dialog'));
		expect(dialog.getByText(/Без интернета останутся: 1 устройство/)).toBeTruthy();
		await click('Убрать', dialog);
		expect(server.sent).toEqual([['PUT', '/policies/Policy0', { rev: 'r1', exits: [], empty: true }]]);
	});

	it('без устройств и сегментов — сразу и без согласия; отказ ядра спрашивает', async () => {
		const server = await open(policy({ devices: [], exits: [{ interface: 'PPPoE0', held: false }] }));
		server.replies[PUT] = [[409, { code: 'policies.last_exit', message: 'есть устройства' }]];
		await click('Убрать выход «Провайдер»');
		expect(server.sent).toEqual([['PUT', '/policies/Policy0', { rev: 'r1', exits: [] }]]);
		await click('Убрать', within(screen.getByRole('dialog')));
		expect(server.sent[1][2]).toEqual({ rev: 'r1', exits: [], empty: true });
	});

	it('отказ роутера: причина и то, что получилось', async () => {
		const server = await open();
		const got = policy({ rev: 'r2', exits: [{ interface: 'PPPoE0', held: false }] });
		server.replies[PUT] = [[502, { code: 'ndms_rejected', message: 'отказ', details: { errors: [{ message: 'no such interface' }], policy: got } }]];
		server.gets['/state'] = state(got);
		await click('Убрать выход «Германия»');
		expect(body()).toContain('Роутер отказал: no such interface.');
		expect(screen.queryByRole('button', { name: 'Убрать выход «Германия»' })).toBeNull();
	});

	it('остановленный компонент: сказано, что интернета через него нет', async () => {
		await open(policy({ exits: [{ interface: 'OpkgTun0', held: false }] }));
		expect(body()).toContain('Компонент «Маршрутизация и прокси (Shoes)» остановлен: через этот выход интернета нет, а другого в политике нет.');
	});
});

describe('«Основное» и чужие правки', () => {
	it('409: новое состояние показано, введённое осталось, повтор идёт с новым rev', async () => {
		const server = await open();
		await type('Работа');
		const theirs = policy({ rev: 'r2', title: 'Из Keenetic' });
		server.replies[PUT] = [[409, { code: 'conflict', message: 'изменили', details: { policy: theirs } }]];
		server.gets['/state'] = state(theirs);
		await click('Сохранить');
		expect(body()).toContain('политику изменили в Keenetic');
		expect(screen.getByRole('heading', { level: 1 }).textContent).toBe('Из Keenetic');
		expect(name().value).toBe('Работа');
		await click('Сохранить');
		expect(server.sent.map((s) => s[2])).toEqual([
			{ rev: 'r1', description: 'Работа' },
			{ rev: 'r2', description: 'Работа' },
		]);
	});

	it('событие не стирает введённое, а «Сохранить» называет rev, который человек видел', async () => {
		const server = await open();
		await type('Работа');
		server.gets['/state'] = state(policy({ rev: 'r2', title: 'Другое' }));
		invalidateResource('policies.state');
		// Подсказки событий склеиваются.
		await vi.advanceTimersByTimeAsync(1000);
		expect(screen.getByRole('heading', { level: 1 }).textContent).toBe('Другое');
		expect(name().value).toBe('Работа');
		await click('Сохранить');
		expect(server.sent[0][2]).toEqual({ rev: 'r1', description: 'Работа' });
	});

	it('своя перестановка не делает черновик устаревшим', async () => {
		const server = await open();
		await type('Работа');
		server.gets['/state'] = state(policy({ rev: 'r2' }));
		server.replies[PUT] = [[200, policy({ rev: 'r2' })]];
		await click('Выше: Провайдер');
		await click('Сохранить');
		expect(server.sent[1][2]).toEqual({ rev: 'r2', description: 'Работа' });
	});

	it('нестандартная политика — только чтение и почему', async () => {
		await open(policy({ name: 'germany-vpn', title: 'germany-vpn', standard: false }));
		expect(screen.queryAllByRole('button')).toEqual([]);
		expect(body()).toContain('Менять эту политику нужно там, где её создали.');
	});
});

describe('устройства и удаление', () => {
	it('выбор: переезд назван, незарегистрированное недоступно, отказ — с именем и причиной', async () => {
		const server = await open(policy(), policy({ name: 'Policy1', title: 'Kids', devices: [TV] }));
		server.replies['PUT /devices'] = [[200, { failed: [{ mac: TV, message: 'сначала зарегистрируйте' }] }]];
		await click('Добавить устройства');
		const drawer = within(screen.getByRole('dialog'));
		expect(drawer.getByRole('checkbox', { name: 'Телевизор' })).toHaveAccessibleDescription('192.168.1.50 · сейчас в политике «Kids»');
		expect(drawer.getByRole('checkbox', { name: NEW })).toBeDisabled();
		expect(drawer.queryByRole('checkbox', { name: 'Телефон' })).toBeNull();
		await fireEvent.click(drawer.getByRole('checkbox', { name: 'Телевизор' }));
		await click('Добавить 1', drawer);
		expect(server.sent).toEqual([['PUT', '/devices', { set: { [TV]: 'Policy0' } }]]);
		expect(body()).toContain('Телевизор — сначала зарегистрируйте');
	});

	it('список не прочитан: причина одной строкой, о сети ни слова, устройство можно вернуть', async () => {
		const server = await open();
		expect(body()).not.toContain('Не удалось прочитать устройства роутера');
		const bound = { mac: PHONE, name: '', address: '', online: false, registered: true, policy: 'Policy0' };
		server.gets['/state'] = { ...state(policy()), devices: [bound], devicesReason: { code: 'unavailable', message: 'роутер отказал: no' } };
		invalidateResource('policies.state');
		await vi.advanceTimersByTimeAsync(1000);
		expect(body()).toContain('Не удалось прочитать устройства роутера: роутер отказал: no');
		expect(body()).not.toContain('не в сети');
		expect(screen.getByRole('button', { name: `Вернуть в «по умолчанию»: ${PHONE}` })).toBeEnabled();
	});

	it('вернуть в «по умолчанию»', async () => {
		const server = await open();
		server.replies['PUT /devices'] = [[200, { failed: [] }]];
		await click('Вернуть в «по умолчанию»: Телефон');
		expect(server.sent).toEqual([['PUT', '/devices', { set: { [PHONE]: null } }]]);
	});

	it('удаление называет, сколько устройств вернётся, и несёт rev', async () => {
		const server = await open();
		await click('Удалить политику');
		const dialog = within(screen.getByRole('dialog'));
		expect(dialog.getByText('1 устройство перейдёт в политику «по умолчанию»: Телефон.')).toBeTruthy();
		await click('Удалить', dialog);
		expect(server.sent).toEqual([['DELETE', '/policies/Policy0', { rev: 'r1' }]]);
	});
});
