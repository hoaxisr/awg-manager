import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { get, writable } from 'svelte/store';

vi.mock('$app/stores', async () => (await import('$lib/test-utils/kitStores')).pageAt('http://router/connections'));
const rows_ = vi.hoisted(() => ({ list: [] as { name: string }[] }));
vi.mock('$lib/stores/modules', async () => {
	const { readable } = await import('svelte/store');
	return { modules: readable<unknown>(null, (set) => set({ data: rows_.list.map((r) => ({ ...r, menu: [], title: {} })) })) };
});

import { notifications } from '$lib/stores/notifications';
import type { Group, Row, Summary } from '$lib/modules/connections/api';
import Page from './Connections.svelte';

const row = (over: Partial<Row> = {}): Row => ({
	proto: 'tcp',
	src: '192.0.2.24',
	srcPort: 51234,
	dst: '203.0.113.17',
	dstPort: 443,
	state: 'ESTABLISHED',
	ttl: 431,
	bytesIn: 2048,
	bytesOut: 1024,
	packets: 12,
	route: 't-1',
	client: { name: 'Ноутбук', mac: '02:00:00:00:00:01' },
	host: 'video.example.net',
	...over,
});
const summary = (over: Partial<Summary> = {}): Summary => ({
	id: 's1',
	at: 1798800000,
	total: 2,
	truncated: false,
	bytesIn: 4096,
	bytesOut: 2048,
	protocols: { tcp: 2, udp: 0, icmp: 0 },
	states: ['ESTABLISHED'],
	routes: [{ key: 't-1', kind: 'tunnel', name: 'Работа', count: 2, bytesIn: 4096, bytesOut: 2048 }],
	missing: [],
	...over,
});

type Reply = { status?: number; body?: unknown };
type Handler = (url: URL, body: unknown) => Reply | Promise<Reply> | undefined;

/** Роутер: подменён только `fetch`; `sent` — что ушло, по порядку. */
function router(handle: Handler = () => undefined, list: Row[] = [row(), row({ srcPort: 51240 })]) {
	const sent: { method: string; path: string; query: URLSearchParams; body: unknown }[] = [];
	let taken = 0;
	vi.stubGlobal(
		'fetch',
		vi.fn(async (input: string, init: RequestInit = {}) => {
			const url = new URL(input, 'http://router');
			const method = init.method ?? 'GET';
			const path = url.pathname.replace('/api/m/connections', '');
			const body = typeof init.body === 'string' ? JSON.parse(init.body) : undefined;
			sent.push({ method, path, query: url.searchParams, body });
			let reply = await handle(url, body);
			if (!reply) {
				if (method === 'POST' && path === '/snapshot') reply = { body: summary({ id: `s${++taken}` }) };
				else if (path.endsWith('/rows')) reply = { body: { total: list.length, offset: 0, rows: list } };
				else reply = { status: 204 };
			}
			const status = reply.status ?? 200;
			return new Response(status === 204 ? null : JSON.stringify(reply.body), { status });
		}),
	);
	return {
		sent,
		calls: () => sent.map((s) => `${s.method} ${s.path}`),
		last: (suffix: string) => sent.filter((s) => s.path.endsWith(suffix)).at(-1)!,
	};
}

const refusal = (status: number, code: string, details?: object): Reply => ({ status, body: { code, message: 'отказ роутера', details } });
const gone = refusal(404, 'connections.snapshot_gone');

async function flush() {
	for (let i = 0; i < 20; i++) await new Promise((r) => setTimeout(r, 0));
	await tick();
}
async function open() {
	const view = render(Page);
	await flush();
	return view;
}
const text = () => document.body.textContent!.replace(/\s+/g, ' ');
const list = () => screen.getByRole('table', { name: 'Соединения' });
const press = async (name: string | RegExp, from: HTMLElement = document.body) => {
	await fireEvent.click(within(from).getAllByRole('button', { name })[0]);
	await flush();
};
const toasts = () => get(notifications).map((n) => n.message);

afterEach(() => {
	cleanup();
	for (const n of get(notifications)) notifications.remove(n.id);
	rows_.list = [];
	vi.unstubAllGlobals();
});

describe('снимок', () => {
	it('берётся при открытии, строки — по нему, с большим трафиком вперёд', async () => {
		const server = router();
		await open();
		expect(server.calls()).toEqual(['POST /snapshot', 'GET /snapshot/s1/rows']);
		expect(server.last('/rows').query.toString()).toBe('offset=0&limit=50&sort=bytes&dir=desc');
		expect(list().textContent).toContain('video.example.net');
		expect(text()).toContain('2 соединения');
		expect(text()).toContain('Работа · туннель');
	});

	it('уход со страницы снимает снимок', async () => {
		const server = router();
		const view = await open();
		view.unmount();
		expect(server.calls().at(-1)).toBe('DELETE /snapshot/s1');
	});

	it('ушли раньше ответа — пришедший снимок снимается, строки не спрашиваются', async () => {
		let answer!: (r: Reply) => void;
		const server = router((url) => (url.pathname.endsWith('/snapshot') ? new Promise<Reply>((r) => (answer = r)) : undefined));
		const view = render(Page);
		await flush();
		view.unmount();
		answer({ body: summary({ id: 'late' }) });
		await flush();
		expect(server.calls()).toEqual(['POST /snapshot', 'DELETE /snapshot/late']);
	});

	it('снимка у модуля нет — берётся новый и запрос повторяется', async () => {
		const server = router((url) => (url.pathname.includes('/s1/rows') ? gone : undefined));
		await open();
		expect(server.calls()).toEqual(['POST /snapshot', 'GET /snapshot/s1/rows', 'POST /snapshot', 'GET /snapshot/s2/rows']);
		expect(list().textContent).toContain('video.example.net');
		expect(screen.queryByRole('alert')).toBeNull();
	});

	it('нет и нового — отказ, третьего раза нет', async () => {
		const server = router((url) => (url.pathname.endsWith('/rows') ? gone : undefined));
		await open();
		expect(server.calls().filter((c) => c === 'POST /snapshot')).toHaveLength(2);
		expect(server.calls().filter((c) => c.endsWith('/rows'))).toHaveLength(2);
		expect(screen.getByRole('alert').textContent).toContain('отказ роутера');
		expect(screen.queryByRole('table', { name: 'Соединения' })).toBeNull();
	});

	it('таблица не читается — отказ и «Повторить»', async () => {
		let broken = true;
		router((url) => (broken && url.pathname.endsWith('/snapshot') ? refusal(503, 'connections.conntrack_unavailable') : undefined));
		await open();
		expect(screen.getByRole('alert').textContent).toContain('Список соединений не прочитан: отказ роутера');
		broken = false;
		await press('Повторить');
		expect(list().textContent).toContain('video.example.net');
		expect(screen.queryByRole('alert')).toBeNull();
	});

	it('сами не обновляемся', async () => {
		vi.useFakeTimers();
		const server = router();
		render(Page);
		await vi.advanceTimersByTimeAsync(600_000);
		vi.useRealTimers();
		expect(server.calls()).toEqual(['POST /snapshot', 'GET /snapshot/s1/rows']);
	});
});

describe('отбор', () => {
	it('строка маршрута отбирает, значок и «Сбросить» снимают', async () => {
		const server = router();
		await open();
		await press('Работа');
		expect(server.last('/rows').query.get('route')).toBe('t-1');
		await press('Убрать фильтр: Работа');
		expect(server.last('/rows').query.get('route')).toBeNull();
		await press('Работа');
		await press('Сбросить');
		expect(server.last('/rows').query.get('route')).toBeNull();
	});

	it('поиск уходит по Enter; поздний ответ прежнего не затирает новый', async () => {
		let slow!: (r: Reply) => void;
		const answer = (host: string): Reply => ({ body: { total: 1, offset: 0, rows: [row({ host })] } });
		const server = router((url) => {
			const q = url.searchParams.get('q');
			if (q === 'old') return new Promise<Reply>((r) => (slow = r));
			if (q === 'new') return answer('new.example.net');
			return undefined;
		});
		await open();
		const field = screen.getByRole('searchbox', { name: 'Поиск' });
		const before = server.sent.length;
		await fireEvent.input(field, { target: { value: 'old' } });
		expect(server.sent.length).toBe(before);
		await fireEvent.submit(field.closest('form')!);
		await fireEvent.input(field, { target: { value: 'new' } });
		await fireEvent.submit(field.closest('form')!);
		await flush();
		slow(answer('old.example.net'));
		await flush();
		expect(list().textContent).toContain('new.example.net');
		expect(list().textContent).not.toContain('old.example.net');
	});

	it('ничего не осталось — сколько всего и сброс', async () => {
		const server = router((url) => (url.searchParams.get('route') ? { body: { total: 0, offset: 0, rows: [] } } : undefined));
		await open();
		await press('Работа');
		expect(text()).toContain('Под фильтр не попало ни одно из 2 соединений.');
		await press('Сбросить фильтр');
		expect(server.last('/rows').query.get('route')).toBeNull();
		expect(list()).toBeTruthy();
	});

	it('сортировка по источнику и обратно', async () => {
		const server = router();
		await open();
		await press(/Источник/, list());
		expect(server.last('/rows').query.toString()).toContain('sort=src&dir=asc');
		await press(/Источник/, list());
		expect(server.last('/rows').query.toString()).toContain('sort=src&dir=desc');
	});

	it('листание; за концом — на последнюю страницу', async () => {
		let total = 120;
		const server = router((url) => {
			if (!url.pathname.endsWith('/rows')) return undefined;
			const offset = Math.min(Number(url.searchParams.get('offset')), total);
			return { body: { total, offset, rows: offset < total ? [row()] : [] } };
		});
		await open();
		expect(text()).toContain('Страница 1 из 3');
		await press('Далее');
		await press('Далее');
		expect(server.last('/rows').query.get('offset')).toBe('100');
		total = 100;
		await press(/^Разорвать 192/);
		expect(server.last('/rows').query.get('offset')).toBe('50');
		expect(text()).toContain('Страница 2 из 2');
	});
});

describe('разрыв', () => {
	it('строка перечитывается из того же снимка, счёт уменьшается', async () => {
		let killed = false;
		const server = router((url, body) => {
			if (url.pathname.endsWith('/kill')) {
				killed = true;
				return { status: 204 };
			}
			if (killed && url.pathname.endsWith('/rows')) return { body: { total: 1, offset: 0, rows: [row({ srcPort: 51240 })] } };
			return void body;
		});
		await open();
		await press('Разорвать 192.0.2.24:51234 → 203.0.113.17:443');
		expect(server.sent.find((s) => s.path === '/kill')!.body).toEqual({
			proto: 'tcp', src: '192.0.2.24', srcPort: 51234, dst: '203.0.113.17', dstPort: 443,
		});
		expect(server.calls().at(-1)).toBe('GET /snapshot/s1/rows');
		expect(list().textContent).not.toContain('51234');
		expect(text()).toContain('1 соединение ');
		expect(text()).toContain('TCP 1');
		expect(screen.getByRole('table', { name: 'Соединения по маршрутам' }).textContent).toMatch(/Работа.*\b1\b/);
		expect(toasts()).toEqual(['Роутер забыл соединение Ноутбук → video.example.net:443. Если программа продолжит его, оно пойдёт по нынешним правилам.']);
	});

	it('отказ: строка остаётся, причина названа', async () => {
		router((url) => (url.pathname.endsWith('/kill') ? refusal(500, 'connections.kill_failed', { errno: 1 }) : undefined));
		await open();
		await press(/^Разорвать 192\.0\.2\.24:51234/);
		expect(list().textContent).toContain('51234');
		expect(text()).toContain('2 соединения');
		expect(toasts()).toEqual(['Не удалось разорвать соединение: роутер отказал (ошибка 1). Оно осталось в списке.']);
	});

	it('только у tcp и udp', async () => {
		router(undefined, [row({ proto: 'icmp', srcPort: 0, dstPort: 0 }), row({ proto: 'udp' })]);
		await open();
		expect(within(list()).getAllByRole('button', { name: /^Разорвать/ })).toHaveLength(1);
	});
});

describe('группы', () => {
	const groups: Group[] = [{ key: '02:00:00:00:00:01', name: 'Ноутбук', sub: '192.0.2.24', count: 60, bytesIn: 1, bytesOut: 1 }];
	const grouped: Handler = (url) => {
		if (url.pathname.endsWith('/groups')) return { body: { total: 1, groups } };
		if (!url.searchParams.get('client')) return undefined;
		const offset = Number(url.searchParams.get('offset'));
		const count = Math.min(Number(url.searchParams.get('limit')), 60 - offset);
		return { body: { total: 60, offset, rows: Array.from({ length: count }, (_, i) => row({ srcPort: 1000 + offset + i })) } };
	};

	it('раскрытие — отдельный запрос строк; «Показать ещё» дописывает; свёрнутая не спрашивается', async () => {
		const server = router(grouped);
		await open();
		await press('По устройствам');
		expect(server.last('/groups').query.get('by')).toBe('client');
		expect(text()).toContain('Устройств: 1');
		expect(screen.queryByRole('table', { name: 'Соединения' })).toBeNull();

		await press(/Ноутбук/);
		expect(server.last('/rows').query.get('client')).toBe('02:00:00:00:00:01');
		expect(within(list()).getAllByRole('row')).toHaveLength(50);
		await press('Показать ещё 10 из 10');
		expect(server.last('/rows').query.get('offset')).toBe('50');
		expect(within(list()).getAllByRole('row')).toHaveLength(60);

		// Тот же снимок после «Обновить»: раскрытая группа остаётся с тем же числом строк.
		await press('Обновить');
		expect(within(list()).getAllByRole('row')).toHaveLength(60);

		await press(/Ноутбук/);
		expect(screen.queryByRole('table', { name: 'Соединения' })).toBeNull();
	});
});

describe('подробности и строки о нехватке', () => {
	it('панель: путь, срок; «Только это устройство» отбирает по MAC', async () => {
		const server = router(undefined, [row({ rules: [{ group: 'Видео', host: 'video.example.net' }], engineGroup: 'Зарубежное' })]);
		await open();
		await press(/^Ноутбук/, list());
		const drawer = screen.getByRole('dialog');
		const body = drawer.textContent!.replace(/\s+/g, ' ');
		for (const part of ['203.0.113.17:443', 'Видео', 'Зарубежное · FIRC', '12 пакетов', '7 минут без трафика', 'IPv4'])
			expect(body).toContain(part);
		await press('Только это устройство', drawer);
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(server.last('/rows').query.get('client')).toBe('02:00:00:00:00:01');
		expect(screen.getByRole('button', { name: 'Убрать фильтр: Ноутбук' })).toBeTruthy();
	});

	const lacking = () =>
		router((url) => (url.pathname.endsWith('/snapshot') ? { body: summary({ missing: ['clients', 'groups', 'sites'], truncated: true }) } : undefined));

	it('без FIRC о его группах не сказано', async () => {
		lacking();
		await open();
		expect(text()).toContain('Не всё получено: нет имён устройств.');
		expect(text()).toMatch(/Показаны первые 32\s768 соединений/);
	});

	it('с FIRC — сказано', async () => {
		rows_.list = [{ name: 'firc' }];
		lacking();
		await open();
		expect(text()).toContain('Не всё получено: нет имён устройств, нет групп FIRC.');
	});

	// Мутация: не спрашивать, стоит ли Shoes, или не назвать `sites` → красный.
	it('с Shoes — сказано про его сайты и правила', async () => {
		rows_.list = [{ name: 'shoes' }];
		lacking();
		await open();
		expect(text()).toContain('Не всё получено: нет имён устройств, нет сайтов и правил Shoes.');
	});

	// Мутация: убрать строку «Правило», значок в списке или разбор `{ru,en}` → красный.
	it('правило Shoes — значком в списке и строкой в панели', async () => {
		router(undefined, [row({ engineRule: { ru: 'Весь QUIC', en: 'All QUIC' } }), row({ srcPort: 51240, engineRule: 'Кино' })]);
		await open();
		expect(within(list()).getByText('Весь QUIC')).toBeTruthy();
		expect(within(list()).getByText('Кино')).toBeTruthy();
		await press(/^Ноутбук/, list());
		expect(screen.getByRole('dialog').textContent!.replace(/\s+/g, ' ')).toContain('Весь QUIC · Shoes');
	});

	// Мутация: в строке или в панели назвать маршрут роутера, потерять группу или разбор `{ru,en}` → красный.
	it('куда отправил Shoes — в столбце маршрута и в панели; без выхода — маршрут роутера', async () => {
		router(undefined, [
			row({ engineExit: { name: 'Нидерланды 1', groups: ['Мой VPN', 'Кино'] } }),
			row({ srcPort: 51240, engineExit: { name: { ru: 'Напрямую', en: 'Direct' } } }),
			row({ srcPort: 51250, engineRule: 'Кино' }),
		]);
		await open();
		const lines = within(list()).getAllByRole('row').slice(1);
		const ways = lines.map((x) => x.querySelector('.way')!.textContent!.replace(/\s+/g, ' ').trim());
		expect(ways).toEqual(['Нидерланды 1через Shoes', 'Напрямуючерез Shoes', 'Работа']);

		const inDrawer = async (line: HTMLElement) => {
			await press(/^Ноутбук/, line);
			const body = screen.getByRole('dialog').textContent!.replace(/\s+/g, ' ');
			await press('Закрыть', screen.getByRole('dialog'));
			return body;
		};
		expect(await inDrawer(lines[0])).toContain('Нидерланды 1 · Мой VPN, Кино, через Shoes');
		expect(await inDrawer(lines[1])).toContain('Напрямую · через Shoes');
		expect(await inDrawer(lines[2])).toContain('Работа · туннель');
	});

	it('соединений нет вовсе', async () => {
		router((url) => (url.pathname.endsWith('/snapshot') ? { body: summary({ total: 0, routes: [] }) } : undefined), []);
		await open();
		expect(text()).toContain('Соединений нет');
		expect(screen.queryByRole('searchbox')).toBeNull();
	});
});
