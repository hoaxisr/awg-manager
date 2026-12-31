import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';

vi.mock('$app/stores', async () => (await import('$lib/test-utils/kitStores')).pageAt('http://router/servers/wireguard/s-1'));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), beforeNavigate: vi.fn() }));
import { beforeNavigate, goto } from '$app/navigation';
import { invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';
import { formOf, settingsOf } from './changes';
import { router, view, settle } from './pages.test-helper';
import ServerPage from './ServerPage.svelte';

afterEach(() => {
	cleanup();
	vi.unstubAllGlobals();
	vi.clearAllMocks();
});

const ASC = {
	qlen: 0,
	jc: 9,
	jmin: 70,
	jmax: 300,
	s1: 20,
	s2: 21,
	s3: 15,
	s4: 14,
	h1: '1',
	h2: '2',
	h3: '3',
	h4: '4',
	randomTrailers: true,
};
const SERVER = view({
	asc: ASC,
	endpointHost: 'home.example.net',
	dns: ['1.1.1.1'],
	lanSegments: ['Bridge0'],
	policy: 'Policy0',
});
/** Раздел целиком, каким его шлёт нетронутая форма (кроме того, что тест поменял). */
const BODY = {
	name: 'Дом',
	address: '10.8.0.1',
	prefix: 24,
	port: 51820,
	mtu: 1376,
	asc: {
		...ASC,
		i1: '',
		i2: '',
		i3: '',
		i4: '',
		i5: '',
		headerProtectionKey: '',
		contentPaddingAddition: '',
		rekeyAfterTime: '',
		rekeyTimeout: '',
		rejectAfterTime: '',
		keepaliveTimeout: '',
		maxHandshakeAttempts: '',
		disableCookies: false,
	},
	endpointHost: 'home.example.net',
	dns: ['1.1.1.1'],
	nat: 'full',
	lanSegments: ['Bridge0'],
	clientsAccess: false,
	policy: 'Policy0',
};
const OPTIONS = {
	segments: [{ id: 'Bridge0', name: 'Home', subnet: '192.168.1.0/24' }],
	policies: [{ id: 'Policy0', name: 'Работа' }],
	modes: ['2.0', '3.1'],
	routerDns: '192.168.1.1',
};


async function open(tab = 'Настройки', server = SERVER) {
	const fake = router({ '/servers/s-1': server, '/options': OPTIONS });
	render(ServerPage, { id: 's-1' });
	await settle();
	await fireEvent.click(screen.getByRole('button', { name: tab }));
	await settle();
	return fake;
}

const field = (label: string) => screen.getByLabelText<HTMLInputElement>(label);
const type = async (label: string, value: string) => {
	await fireEvent.input(field(label), { target: { value } });
	await tick();
};
const button = (name: string) => screen.queryByRole('button', { name });
const press = async (name: string, inside: HTMLElement = document.body) => {
	await fireEvent.click(within(inside).getByRole('button', { name }));
	await settle();
};
/** Сохранить в полосе, а не в окне подтверждения. */
const save = () => press('Сохранить', document.querySelector<HTMLElement>('.save-bar')!);
const dialog = () => screen.queryByRole('dialog');

describe('настройки сервера', () => {
	it('без изменений сохранять нечего; PUT несёт раздел целиком (B14)', async () => {
		const { sent } = await open();
		expect(button('Сохранить')).toBeNull();
		await type('Название', 'Квартира');
		await save();
		expect(sent).toEqual([['PUT', '/servers/s-1', { ...BODY, name: 'Квартира' }]]);
		expect(dialog()).toBeNull();
	});

	it('DNS «Роутер» — пустой список', () => {
		expect(settingsOf({ ...formOf(SERVER), dnsOwn: false })!.dns).toEqual([]);
	});

	it('«Доступ к клиентам» стоит в «Доступе» и уходит в PUT (B46)', async () => {
		const { sent } = await open();
		const toggle = screen.getByRole<HTMLInputElement>('checkbox', { name: 'Доступ к клиентам' });
		expect(toggle.checked).toBe(false);
		expect(toggle.closest('section')!.querySelector('h2')!.textContent).toBe('Доступ');
		await fireEvent.click(toggle);
		await tick();
		await save();
		expect(sent).toEqual([['PUT', '/servers/s-1', { ...BODY, clientsAccess: true }]]);
	});

	it('пункт роутера называет его адрес', async () => {
		await open();
		await fireEvent.click(screen.getByRole('button', { name: /DNS/ }));
		expect(screen.getByText('Роутер (192.168.1.1)')).toBeTruthy();
	});

	it('смена DNS — без подтверждения', async () => {
		const { sent } = await open();
		await type('Адрес DNS', '9.9.9.9, 1.1.1.1');
		await save();
		expect(dialog()).toBeNull();
		expect(sent).toEqual([['PUT', '/servers/s-1', { ...BODY, dns: ['9.9.9.9', '1.1.1.1'] }]]);
	});

	it('смена порта — подтверждение с числом клиентов; отмена ничего не шлёт (B15)', async () => {
		const { sent } = await open();
		await type('Порт', '51999');
		await save();
		expect(dialog()!.textContent).toContain('выдать конфигурацию заново: 2.');
		expect(sent).toEqual([]);
		await press('Отмена', dialog()!);
		expect(sent).toEqual([]);
		await save();
		await press('Сохранить', dialog()!);
		expect(sent).toEqual([['PUT', '/servers/s-1', { ...BODY, port: 51999, reissue: true }]]);
	});

	it('отказ reissue_needed — то же подтверждение по числам ответа', async () => {
		const fake = await open();
		fake.replies['PUT /servers/s-1'] = [
			[409, { code: 'awgserver.reissue_needed', message: 'файлы', details: { fields: ['port'], peers: 7 } }],
		];
		await type('Название', 'Квартира');
		await save();
		expect(dialog()!.textContent).toContain('заново: 7.');
		expect(screen.queryByRole('alert')).toBeNull();
		await press('Сохранить', dialog()!);
		expect(fake.sent[1][2]).toEqual({ ...BODY, name: 'Квартира', reissue: true });
	});

	const described = (e: Element) => document.getElementById(e.getAttribute('aria-describedby') ?? '')?.textContent ?? '';
	const refuse = async (details: object) => {
		const fake = await open();
		fake.replies['PUT /servers/s-1'] = [[409, { code: 'conflict', message: 'не годится', details }]];
		await type('Название', 'Квартира');
		await save();
	};

	it.each<[string, () => Element]>([
		['name', () => field('Название')],
		['address', () => field('Адрес и маска')],
		['prefix', () => field('Адрес и маска')],
		['port', () => field('Порт')],
		['mtu', () => field('MTU')],
		['endpointHost', () => field('Адрес')],
		['dns', () => field('Адрес DNS')],
		['nat', () => screen.getByRole('button', { name: /Режим/ })],
		['policy', () => screen.getByRole('button', { name: /Политика/ })],
	])('отказ о поле %s — под ним, правка его снимает', async (name, at) => {
		await refuse({ field: name });
		expect(described(at())).toContain('не годится');
		await type('Название', 'Дача');
		expect(described(at())).not.toContain('не годится');
	});

	it('отказ о сегментах — под флажками', async () => {
		await refuse({ field: 'lanSegments' });
		const under = screen.getByRole('checkbox', { name: /Home/ }).closest('.field')!;
		expect(under.textContent).toContain('не годится');
	});

	it('отказ без поля ни под одним полем не встаёт', async () => {
		await refuse({ step: 'settings' });
		expect(screen.getAllByText(/не годится/)).toHaveLength(1);
		expect(described(field('Название'))).not.toContain('не годится');
	});

	it('чужие списки доступа названы в «Доступе»; нет их — нет и строки', async () => {
		await open();
		expect(screen.queryByText(/Списки доступа/)).toBeNull();
		cleanup();
		await open('Настройки', { ...SERVER, foreignAcl: ['_WEBADMIN', 'block'] });
		const line = screen.getByText(/Списки доступа _WEBADMIN, block поставлены не из панели/);
		expect(line.closest('section')!.querySelector('h2')!.textContent).toBe('Доступ');
	});

	it('перечитывание по событию введённое не затирает, нетронутое обновляет', async () => {
		const fake = await open();
		await type('Название', 'Квартира');
		fake.gets['/servers/s-1'] = { ...SERVER, name: 'Чужое', mtu: 1280 };
		invalidateResource('awgserver.servers');
		await new Promise((r) => setTimeout(r, LISTENER_COALESCE_MS + 10));
		await settle();
		expect(field('Название').value).toBe('Квартира');
		expect(field('MTU').value).toBe('1280');
	});

	it('уход с несохранённым спрашивает', async () => {
		await open();
		const guard = vi.mocked(beforeNavigate).mock.calls[0][0];
		const leave = () => {
			const cancel = vi.fn();
			guard({ type: 'link', to: { url: new URL('http://router/'), route: { id: '/' }, params: {} }, from: null, cancel } as never);
			return cancel;
		};
		expect(leave()).not.toHaveBeenCalled();
		await type('Название', 'Квартира');
		expect(leave()).toHaveBeenCalled();
	});

	it('удаление — подтверждение с числом клиентов, после — список', async () => {
		const { sent } = await open();
		await press('Удалить сервер');
		expect(dialog()!.textContent).toContain('Клиентов: 2.');
		expect(sent).toEqual([]);
		await press('Удалить', dialog()!);
		expect(sent).toEqual([['DELETE', '/servers/s-1', undefined]]);
		expect(goto).toHaveBeenCalledWith('/servers/wireguard');
	});
});

describe('маскировка', () => {
	it('«Создать другие значения» заполняет поля поверх и ничего не сохраняет', async () => {
		const kept = { contentPaddingAddition: '16', rekeyAfterTime: '120-150', disableCookies: true };
		const fake = await open('Маскировка', { ...SERVER, asc: { ...ASC, ...kept } });
		expect(screen.getByText('AmneziaWG 3.1', { selector: '.kv-value' })).toBeTruthy();
		expect(screen.queryByText('I1')).toBeNull();
		fake.replies['POST /servers/s-1/asc/generate'] = [[200, { ...ASC, jc: 10, headerProtectionKey: 'bmV3' }]];
		await press('Создать другие значения');
		expect(field('Jc').value).toBe('10');
		expect(fake.sent).toEqual([['POST', '/servers/s-1/asc/generate', undefined]]);
		await save();
		expect(dialog()!.textContent).toContain('заново: 2.');
		await press('Сохранить', dialog()!);
		expect(fake.sent[1][2]).toEqual({ ...BODY, asc: { ...BODY.asc, ...kept, jc: 10, headerProtectionKey: 'bmV3' }, reissue: true });
		// Отправленный ключ в форме не остаётся.
		expect(field('HeaderProtectionKey').value).toBe('');
	});
});
