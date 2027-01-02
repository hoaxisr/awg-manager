import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';

vi.mock('$app/stores', async () => (await import('$lib/test-utils/kitStores')).pageAt('http://router/servers/wireguard'));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), beforeNavigate: vi.fn() }));
import { goto } from '$app/navigation';
import { notifications } from '$lib/stores/notifications';
import { router, view, settle } from './pages.test-helper';
import ServersPage from './ServersPage.svelte';

const OPTIONS = {
	subnet: '10.20.0.0/24',
	port: 51821,
	segments: [
		{ id: 'Bridge1', name: 'Гости', subnet: '10.1.30.0/24' },
		{ id: 'Bridge0', name: 'Дом', subnet: '192.168.1.0/24' },
	],
	policies: [],
	endpointHost: 'home.example.net',
	modes: ['2.0', '3.1'],
};

afterEach(() => {
	cleanup();
	vi.unstubAllGlobals();
	vi.clearAllMocks();
});

const field = (label: string) => screen.getByLabelText<HTMLInputElement>(label);
const hintOf = (label: string) => document.getElementById(field(label).getAttribute('aria-describedby') ?? '')?.textContent ?? '';
const type = (label: string, value: string) => fireEvent.input(field(label), { target: { value } });
const button = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });
const submit = async () => {
	await fireEvent.click(button('Создать'));
	await settle();
};

async function open(options: object = OPTIONS, over: Record<string, unknown> = {}) {
	const fake = router({ '/servers': [], '/options': options, '/servers/s-9': view({ id: 's-9' }), ...over });
	fake.replies['POST /servers'] = [[201, { id: 's-9' }]];
	render(ServersPage);
	await settle();
	await fireEvent.click(button('Добавить сервер'));
	await settle();
	await type('Название', 'Офис');
	return fake;
}
async function access(label: string) {
	await fireEvent.click(screen.getByRole('button', { name: /Доступ клиентов/ }));
	await fireEvent.click(screen.getByRole('option', { name: label }));
}

describe('создание сервера (B8)', () => {
	it('подсказки подставлены, найденный адрес не присылается; доступ «всё» — правкой после', async () => {
		const { sent } = await open();
		expect([field('Адрес сервера').value, field('Порт').value]).toEqual(['10.20.0.1/24', '51821']);
		expect(field('Адрес для клиентов').value).toBe('home.example.net');
		await submit();
		expect(sent[0]).toEqual(['POST', '/servers', { name: 'Офис', mode: '3.1', address: '10.20.0.1', prefix: 24, port: 51821 }]);
		expect(sent[1].slice(0, 2)).toEqual(['PUT', '/servers/s-9']);
		expect(sent[1][2]).toMatchObject({ nat: 'full', lanSegments: ['Bridge0'] });
		expect(goto).toHaveBeenCalledWith('/servers/wireguard/s-9');
	});

	it('«только интернет» — один POST; свой адрес и режим 2.0 уходят', async () => {
		const { sent } = await open();
		await access('Только интернет');
		await fireEvent.click(screen.getByRole('button', { name: '2.0' }));
		await type('Адрес для клиентов', ' vpn.example.org ');
		await type('Адрес сервера', '10.30.0.5/16');
		await type('Порт', '443');
		await submit();
		expect(sent).toEqual([
			['POST', '/servers', { name: 'Офис', mode: '2.0', address: '10.30.0.5', prefix: 16, port: 443, endpointHost: 'vpn.example.org' }],
		]);
	});

	it('«только домашняя сеть» — без подмены адреса', async () => {
		const { sent } = await open();
		await access('Только домашняя сеть');
		await submit();
		expect(sent[1][2]).toMatchObject({ nat: 'none', lanSegments: ['Bridge0'] });
	});

	it('доступ не настроился — сервер остаётся, человек узнаёт', async () => {
		const failed = vi.spyOn(notifications, 'error');
		const fake = await open();
		fake.replies['PUT /servers/s-9'] = [[502, { code: 'ndms_timeout', message: 'NDMS не ответил' }]];
		await submit();
		expect(failed.mock.calls[0][0]).toContain('доступ клиентов не настроен');
		expect(goto).toHaveBeenCalledWith('/servers/wireguard/s-9');
	});

	it.each([
		['name', 'Название'],
		['address', 'Адрес сервера'],
		['prefix', 'Адрес сервера'],
		['port', 'Порт'],
		['endpointHost', 'Адрес для клиентов'],
	])('отказ о поле %s — под своим полем, окно открыто', async (name, label) => {
		const fake = await open();
		fake.replies['POST /servers'] = [[409, { code: 'conflict', message: 'не годится', details: { field: name } }]];
		await submit();
		expect(hintOf(label)).toContain('не годится');
		expect(screen.queryByRole('alert')?.textContent ?? '').not.toContain('не создан');
		expect(screen.getByRole('dialog')).toBeTruthy();
		expect(goto).not.toHaveBeenCalled();
	});

	it.each([
		['без поля: по тексту оно не угадывается', undefined],
		['о поле, которого в окне нет', { field: 'mtu' }],
	])('отказ %s — под окном', async (_, details) => {
		const fake = await open();
		fake.replies['POST /servers'] = [[409, { code: 'conflict', message: 'порт 51821 занят', details }]];
		await submit();
		expect(screen.getByRole('alert').textContent).toContain('Сервер не создан: порт 51821 занят');
		expect(hintOf('Порт')).not.toContain('занят');
	});

	it('непринятая маскировка — у версии, прочий отказ — под окном', async () => {
		const fake = await open();
		fake.replies['POST /servers'] = [
			[502, { code: 'awgserver.asc_not_applied', message: 'выберите 2.0', details: { field: 'mode', step: 'asc' } }],
			[502, { code: 'ndms_timeout', message: 'NDMS не ответил', details: { step: 'interface' } }],
		];
		await submit();
		expect(screen.getByRole('alert').textContent).toBe('выберите 2.0');
		await submit();
		expect(screen.getByRole('alert').textContent).toContain('Сервер не создан');
	});

	it.each([
		['203.0.113.7', 'Белый адрес роутера'],
		['home.example.net', 'Домен KeenDNS'],
		[undefined, 'Белого адреса и прямого доступа KeenDNS не нашлось'],
	])('адрес для клиентов %s', async (endpointHost, hint) => {
		await open({ ...OPTIONS, endpointHost });
		expect(hintOf('Адрес для клиентов')).toContain(hint);
	});

	it('без домашней сети остаётся «только интернет»', async () => {
		const { sent } = await open({ ...OPTIONS, segments: [] });
		await fireEvent.click(screen.getByRole('button', { name: /Доступ клиентов/ }));
		expect(within(screen.getByRole('listbox')).getByRole('option', { name: 'Только домашняя сеть' })).toHaveProperty('disabled', true);
		await fireEvent.keyDown(document.body, { key: 'Escape' });
		await submit();
		expect(sent).toHaveLength(1);
	});

	it('негодный адрес или порт — создать нельзя', async () => {
		await open();
		await type('Адрес сервера', '10.20.0.1');
		expect(button('Создать').disabled).toBe(true);
		await type('Адрес сервера', '10.20.0.1/24');
		await type('Порт', '70000');
		expect(button('Создать').disabled).toBe(true);
	});
});
