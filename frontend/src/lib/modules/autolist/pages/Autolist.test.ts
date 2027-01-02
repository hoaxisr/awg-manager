import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, screen, within } from '@testing-library/svelte';
import { get } from 'svelte/store';

vi.mock('$app/navigation', () => ({ goto: vi.fn(async () => {}), beforeNavigate: vi.fn() }));
vi.mock('$app/stores', async () => (await import('$lib/test-utils/kitStores')).pageAt('http://router/autolist'));
vi.mock('$lib/api/events', () => import('$lib/test-utils/coreStream'));

import { notificationCenter } from '$lib/stores/notificationCenter';
import { flush } from '$lib/test-utils/flush';
import { event } from '$lib/test-utils/coreStream';
import { lists, open, shoes, site, state } from '../pages.test-helper';

const button = (name: string | RegExp) => screen.getByRole<HTMLButtonElement>('button', { name });
const press = async (name: string | RegExp) => {
	await fireEvent.click(button(name));
	await flush();
};
const tab = press;
const choose = async (option: string) => {
	await fireEvent.click(button(/^Туннель, группа или прокси/));
	await fireEvent.click(screen.getByRole('option', { name: option }));
	await flush();
};
const mode = (name: RegExp) => fireEvent.click(screen.getByRole('radio', { name }));
const RULE = '/api/m/shoes/model/autolist';
const written = (target: object): [number, unknown] => [200, { rev: 'r8', index: 1, target }];
const THREE = [site('forum.example'), site('photos.example'), site('chat.example')];

afterEach(() => {
	cleanup();
	vi.useRealTimers();
	notificationCenter.restore([]);
	vi.unstubAllGlobals();
});

describe('autolist: the first visit', () => {
	const NEW = state({ enabled: false, shoes: 'noRule', exit: undefined, watching: false });

	it('puts the rule first and then starts the search with the chosen mode', async () => {
		const { sent, replies } = await open(NEW, lists(), shoes(null));
		expect(button('Начать поиск')).toBeDisabled();
		expect(screen.queryByRole('checkbox')).toBeNull();
		replies[`PUT ${RULE}`] = [written({ tunnel: 't2' })];
		await choose('Дом');
		await mode(/^Добавлять сразу/);
		expect(screen.getByText(/увидят его адрес вместо домашнего/)).toBeInTheDocument();
		await press('Начать поиск');
		expect(sent).toEqual([
			['PUT', RULE, { rev: 'r7', target: { tunnel: 't2' } }],
			['PUT', '/settings', { enabled: true, mode: 'add' }],
		]);
	});

	it('the only way is chosen already', async () => {
		await open(NEW, lists(), shoes(null, { '/api/m/shoes/model': { rules: [], groups: [] }, '/api/m/shoes/proxies': [], '/api/tunnels': [{ id: 't1', name: 'Дом', enabled: true, state: 'running' }] }));
		expect(button('Начать поиск')).toBeEnabled();
	});

	it('the rule is in place but the search did not start: the same view says why, and the second press does not write the rule again', async () => {
		const { gets, sent, replies } = await open(NEW, lists(), shoes(null));
		replies[`PUT ${RULE}`] = [written({ tunnel: 't1' })];
		replies['PUT /settings'] = [[500, { code: 'x', message: 'диск полон' }]];
		await choose('Нидерланды');
		await press('Начать поиск');
		expect(screen.getByRole('alert')).toHaveTextContent('Поиск не начался: диск полон');
		gets['/state'] = state();
		await press('Начать поиск');
		expect(sent.map(([, path]) => path)).toEqual([RULE, '/settings', '/settings']);
		expect(screen.getByRole('checkbox', { name: 'Поиск сайтов' })).toBeChecked();
	});

	it('without a tunnel and a proxy leads to the tunnels', async () => {
		await open(NEW, lists(), shoes(null, { '/api/m/shoes/model': { rules: [], groups: [] }, '/api/m/shoes/proxies': [], '/api/tunnels': [] }));
		expect(screen.getByText('Отправлять пока некуда')).toBeInTheDocument();
		expect(screen.getByRole('button', { name: 'К туннелям' })).toHaveAttribute('href', '/tunnels');
		expect(button('Начать поиск')).toBeDisabled();
	});
});

describe('autolist: what stands in the way', () => {
	it('no Shoes: nothing but the component to install, and Shoes is not asked', async () => {
		const { asked } = await open(state({ shoes: 'absent', exit: undefined, watching: false, added: 3 }));
		expect(screen.getByRole('button', { name: 'К компонентам' })).toHaveAttribute('href', '/updates');
		expect(screen.queryByRole('checkbox')).toBeNull();
		expect(asked.filter((path) => path.includes('shoes'))).toEqual([]);
	});

	it.each([
		['waiting', 'Маршрутизация Shoes выключена', 'К маршрутизации', '/engine/shoes'],
		['noDns', 'Нужен Fake DNS', 'К настройкам маршрутизации', '/engine/shoes?tab=settings'],
		['noRule', 'Не выбрано, куда отправлять сайты', 'Выбрать', '/autolist?tab=settings'],
	] as const)('%s is said with where to go', async (now, title, link, href) => {
		await open(state({ shoes: now, exit: undefined, watching: false }));
		expect(screen.getByText(title)).toBeInTheDocument();
		expect(screen.getByRole('button', { name: link })).toHaveAttribute('href', href);
		expect(screen.getByText('Ждёт')).toBeInTheDocument();
	});

	it.each([
		['noBridges', 'Не нашлась домашняя сеть'],
		['capture', 'Не получается следить за соединениями'],
	] as const)('the trouble %s is said in plain words', async (problem, title) => {
		await open(state({ problem, watching: false }));
		expect(screen.getByRole('alert')).toHaveTextContent(title);
		expect(screen.getByText('Не работает')).toBeInTheDocument();
	});
});

describe('autolist: found sites', () => {
	const FOUND = state({ found: THREE });

	it('a row says what happened and through what it opens; its links add and hide this site only', async () => {
		const { sent, gets } = await open(FOUND);
		const row = button('forum.example').closest('tr')!;
		for (const text of ['Соединение сбрасывается', 'Ноутбук', '0,3 с', '4 минуты назад']) expect(row).toHaveTextContent(text);
		expect(screen.getByRole('columnheader', { name: 'Нидерланды' })).toBeInTheDocument();
		gets['/state'] = state({ found: THREE.slice(1), added: 1 });
		await press('Добавить: forum.example');
		expect(screen.queryByText('forum.example')).toBeNull();
		await vi.waitFor(() => expect(button('photos.example')).toHaveFocus());
		await press('Скрыть: chat.example');
		expect(sent).toEqual([['POST', '/add', { domains: ['forum.example'] }], ['POST', '/hide', { domains: ['chat.example'], byHand: false }]]);
	});

	it('several are added at once', async () => {
		const { sent } = await open(FOUND);
		await fireEvent.click(screen.getByRole('checkbox', { name: 'Выбрать все' }));
		for (const name of ['photos.example', 'chat.example', 'chat.example']) await fireEvent.click(screen.getByRole('checkbox', { name }));
		await press('Добавить (2)');
		expect(sent).toEqual([['POST', '/add', { domains: ['forum.example', 'chat.example'] }]]);
	});

	it('the drawer says what else will go with the site', async () => {
		const { sent } = await open(state({ found: [site('xn--80a1acny.example')] }));
		await press('почта.example');
		const drawer = within(screen.getByRole('dialog'));
		expect(drawer.getByText('xn--80a1acny.example')).toBeInTheDocument();
		expect(drawer.getByText('198.51.100.24')).toBeInTheDocument();
		expect(drawer.getByText(/пойдёт почта\.example со всеми поддоменами, например img\.почта\.example/)).toBeInTheDocument();
		await fireEvent.click(drawer.getByRole('button', { name: 'Добавить' }));
		await flush();
		expect(sent).toEqual([['POST', '/add', { domains: ['xn--80a1acny.example'] }]]);
		expect(screen.queryByRole('dialog')).toBeNull();
	});

	it('a full list is said by the table, the site stays', async () => {
		const { replies } = await open(FOUND);
		replies['POST /add'] = [[409, { code: 'autolist.full', message: 'm', details: { limit: 2000 } }]];
		await press('Добавить: forum.example');
		expect(screen.getByRole('alert')).toHaveTextContent('Список полон: в нём не больше 2000 доменов');
		expect(button('forum.example')).toBeInTheDocument();
	});

	it('the hourly limit is said only when sites are added by themselves', async () => {
		await open(state({ found: THREE, mode: 'add', addedLastHour: 50 }));
		expect(screen.getByText('За последний час сами добавились 50 сайтов — больше пока нельзя')).toBeInTheDocument();
		cleanup();
		await open(state({ found: THREE, addedLastHour: 50 }));
		expect(screen.queryByText(/За последний час/)).toBeNull();
	});

	it('an empty list says why it is empty', async () => {
		await open(state());
		expect(screen.getByText(/После перезагрузки роутера список набирается заново/)).toBeInTheDocument();
		cleanup();
		await open(state({ enabled: false, watching: false, added: 2 }));
		expect(screen.getByText('Добавленные раньше по-прежнему идут через «Нидерланды».')).toBeInTheDocument();
		cleanup();
		await open(state({ shoes: 'waiting', exit: undefined, watching: false }));
		expect(screen.getByText('Они появятся, когда заработает маршрутизация.')).toBeInTheDocument();
	});

	it('a device with its own DNS is named with the site and what to do', async () => {
		await open(state({ ownDns: [{ device: { mac: '02:00:00:00:00:02', name: 'Планшет' }, domain: 'news.example', at: 1 }] }));
		expect(screen.getByText('Планшет')).toBeInTheDocument();
		expect(screen.getByText('Мимо туннеля открывает news.example')).toBeInTheDocument();
		expect(screen.getByText(/Выключите в браузере защищённый DNS/)).toBeInTheDocument();
	});

	it('the event rereads the list; the ways only when Shoes or the exit changed', async () => {
		const { gets, asked } = await open(state());
		vi.useFakeTimers();
		const ways = () => asked.filter((path) => path === '/api/m/shoes/model').length;
		expect(ways()).toBe(1);
		gets['/state'] = FOUND;
		await event('autolist.state');
		await flush();
		expect(button('forum.example')).toBeInTheDocument();
		expect(ways()).toBe(1);
		gets['/state'] = state({ exit: 'Дом' });
		await event('autolist.state');
		await flush();
		expect(ways()).toBe(2);
	});
});

describe('autolist: the search switch', () => {
	it('turns the search off and says so when it is refused', async () => {
		const { sent, replies } = await open(state());
		const box = screen.getByRole('checkbox', { name: 'Поиск сайтов' });
		replies['PUT /settings'] = [[500, { code: 'x', message: 'диск полон' }]];
		await fireEvent.input(box, { target: { checked: false } });
		await flush();
		expect(sent).toEqual([['PUT', '/settings', { enabled: false }]]);
		expect(box).toBeChecked();
		expect(get(notificationCenter).map((n) => n.message)).toEqual(['Не удалось выключить «Поиск сайтов»: диск полон']);
	});
});

describe('autolist: added sites', () => {
	it('are found by letters and by punycode, and removed one by one', async () => {
		const { sent } = await open(state({ added: 2 }), lists(['news.example', 'xn--80a1acny.example']));
		await tab(/^Добавленные/);
		expect(screen.getByText('почта.example').closest('tr')).toHaveTextContent('Вручную');
		for (const q of ['ПОЧ', 'xn--']) {
			await fireEvent.input(screen.getByRole('searchbox'), { target: { value: q } });
			expect(screen.getAllByRole('row')).toHaveLength(2);
		}
		await press('Удалить: почта.example');
		expect(sent).toEqual([['POST', '/remove', { domains: ['xn--80a1acny.example'] }]]);
	});

	it('when sites add themselves, it is said that a deleted one is hidden', async () => {
		await open(state({ mode: 'add', added: 1 }), lists(['news.example']));
		await tab(/^Добавленные/);
		expect(screen.getByText(/попадёт в «Не предлагать»/)).toBeInTheDocument();
	});

	it('a long list comes in parts', async () => {
		await open(state({ added: 120 }), lists(Array.from({ length: 120 }, (_, i) => `s${i}.example`)));
		await tab(/^Добавленные/);
		expect(screen.getAllByRole('row')).toHaveLength(51);
		await press('Показать ещё');
		expect(screen.getAllByRole('row')).toHaveLength(101);
	});
});

describe('autolist: settings', () => {
	it('the new target goes into the rule, the mode into the module, and only what was changed', async () => {
		const { sent, replies } = await open(state());
		await tab('Настройки');
		expect(button(/^Туннель, группа или прокси/)).toHaveTextContent('Нидерланды');
		expect(screen.queryByRole('button', { name: 'Сохранить' })).toBeNull();
		replies[`PUT ${RULE}`] = [written({ group: 'g' })];
		await choose('Видео');
		await press('Сохранить');
		expect(sent).toEqual([['PUT', RULE, { rev: 'r7', target: { group: 'g' } }]]);
		await mode(/^Добавлять сразу/);
		await press('Сохранить');
		expect(sent.slice(1)).toEqual([['PUT', '/settings', { mode: 'add' }]]);
	});

	it('the rule was changed meanwhile: the draft stays with the reason, and other tabs do not lose it', async () => {
		const { replies } = await open(state());
		await tab('Настройки');
		replies[`PUT ${RULE}`] = [[409, { code: 'shoes.rules_changed', message: 'правила сменились' }]];
		await choose('Дом');
		await press('Сохранить');
		expect(screen.getByRole('alert')).toHaveTextContent('Не сохранено: правила сменились');
		await tab('Найденные');
		await tab('Настройки');
		expect(button(/^Туннель, группа или прокси/)).toHaveTextContent('Дом');
	});

	it('a domain in Cyrillic goes to «Do not suggest» in punycode; a typo does not go', async () => {
		const { sent } = await open(state({ hidden: 1 }), lists([], ['bank.example']));
		await tab('Настройки');
		const field = screen.getByRole('textbox', { name: 'Домен' });
		const add = async (text: string) => {
			await fireEvent.input(field, { target: { value: text } });
			await fireEvent.submit(field.closest('form')!);
			await flush();
		};
		await add('но$т');
		expect(field).toHaveAccessibleDescription('«но$т» — не домен сайта');
		expect(sent).toEqual([]);
		await add('https://Почта.example/x');
		expect(sent).toEqual([['POST', '/hide', { domains: ['xn--80a1acny.example'], byHand: true }]]);
		expect(field).toHaveValue('');
		await press('Убрать: bank.example');
		expect(sent.at(-1)).toEqual(['POST', '/unhide', { domains: ['bank.example'] }]);
	});

	it('the refusal of a domain stays at its field with what was typed', async () => {
		const { replies } = await open(state());
		await tab('Настройки');
		replies['POST /hide'] = [[400, { code: 'autolist.bad_domain', message: 'm', details: { domain: 'nas.lan' } }]];
		const field = screen.getByRole('textbox', { name: 'Домен' });
		await fireEvent.input(field, { target: { value: 'nas.lan' } });
		await fireEvent.submit(field.closest('form')!);
		await flush();
		expect(field).toHaveAccessibleDescription('«nas.lan» — не домен сайта');
		expect(field).toHaveValue('nas.lan');
	});
});
