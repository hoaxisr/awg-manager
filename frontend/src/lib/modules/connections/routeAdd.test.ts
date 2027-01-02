import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { get } from 'svelte/store';

const installed = vi.hoisted(() => ({ list: [] as { name: string; state: string }[] }));
vi.mock('$lib/stores/modules', async () => {
	const { readable } = await import('svelte/store');
	return { modules: readable<unknown>(null, (set) => set({ data: installed.list })) };
});

import type { Rule } from '$lib/components/routing/shoesRule';
import { notifications } from '$lib/stores/notifications';
import AddToRoute from './AddToRoute.svelte';
import type { Row } from './api';
import ConnDrawer from './ConnDrawer.svelte';
import type { Engine } from './routeTarget';
import WhoIs from './WhoIs.svelte';

const row = (over: Partial<Row> = {}): Row => ({
	proto: 'tcp', src: '192.0.2.24', srcPort: 51234, dst: '203.0.113.17', dstPort: 443,
	bytesIn: 1, bytesOut: 1, packets: 1, route: 't-1', host: 'video.example.com', public: true, ...over,
});

type Reply = { status?: number; body?: unknown };
/** Роутер: подменён только `fetch`; ключ — «МЕТОД путь?запрос». */
function router(replies: Record<string, Reply> = {}) {
	const sent: { call: string; body: unknown }[] = [];
	vi.stubGlobal(
		'fetch',
		vi.fn(async (input: string, init: RequestInit = {}) => {
			const url = new URL(input, 'http://router');
			const call = `${init.method ?? 'GET'} ${url.pathname}${url.search}`;
			sent.push({ call, body: typeof init.body === 'string' ? JSON.parse(init.body) : undefined });
			const reply = replies[call] ?? { status: 404, body: { code: 'not_found', message: call } };
			return new Response(JSON.stringify(reply.body ?? {}), { status: reply.status ?? 200 });
		}),
	);
	return { sent, posts: () => sent.filter((s) => s.call.startsWith('POST')) };
}

const F = '/api/m/firc';
const group = (rules: object[] = []) => ({ id: 'g1', name: 'Видео', interface: 'wg0', enable: true, rules });
const firc = (rules: object[] = [], running = true): Record<string, Reply> => ({
	[`GET ${F}/status`]: { body: { state: 'ready', owner: 'awgm', running } },
	[`GET ${F}/v1/groups`]: { body: { groups: [group(), { id: 'd', name: 'Свои ответы', interface: 'dns', enable: true }] } },
	[`GET ${F}/v1/groups?with_rules=true`]: { body: { groups: [group(rules)] } },
	[`POST ${F}/v1/groups/g1/rules?save=true`]: {},
});

const S = '/api/m/shoes';
const rule = (over: Partial<Rule>): Rule => ({
	sources: [], domains: [], domainSuffixes: [], ipCidrs: [], ruleSets: [], quic: false, target: { tunnel: 't-1' }, ...over,
});
const RULES = {
	groups: [],
	rules: [
		rule({ title: 'Кино', ruleSets: ['tg'], quic: true }),
		rule({ domainSuffixes: ['a.example'], sources: ['192.0.2.5'] }),
		rule({ quic: true }),
	],
	ruleSets: [{ tag: 'tg', title: 'Telegram', url: 'https://e.example/a.srs', format: 'srs', updateInterval: null, via: null }],
};
const shoes = (held = true, add: Reply = { body: RULES }): Record<string, Reply> => ({
	[`GET ${S}/model`]: { body: RULES },
	[`GET ${S}/state`]: { body: { right: { held } } },
	[`GET ${S}/nodes`]: { body: { tunnels: [], proxies: [], groups: [] } },
	[`GET ${S}/ifaces`]: { body: [] },
	[`GET ${S}/proxies`]: { body: [] },
	'GET /api/tunnels': { body: [] },
	[`POST ${S}/model/rule-match`]: add,
});

function open(engine: Engine, over: Partial<Row> = {}) {
	const onkill = vi.fn();
	const onclose = vi.fn();
	render(AddToRoute, { props: { engine, row: row(over), onkill, onclose } });
	return { onkill, onclose };
}
const pick = async (name: RegExp) => fireEvent.click(await screen.findByRole('radio', { name }));
const add = () => fireEvent.click(screen.getByRole('button', { name: 'Добавить' }));
const toast = () => get(notifications).at(-1);

afterEach(() => {
	cleanup();
	vi.unstubAllGlobals();
	for (const n of get(notifications)) notifications.remove(n.id);
	installed.list = [];
});

describe('«Кто это»', () => {
	const ASK = 'GET /api/m/connections/whois?ip=203.0.113.17';

	// Мутация: спрашивать при открытии / показывать код страны → красный.
	it('спрашивает только по нажатию и называет страну', async () => {
		const r = router({ [ASK]: { body: { owner: 'EXAMPLE-NET', country: 'NL' } } });
		render(WhoIs, { props: { row: row() } });
		expect(r.sent).toEqual([]);
		expect(screen.getByText('Адрес увидят DNS-серверы и Team Cymru, справочник владельцев сетей')).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('button', { name: 'Кто это' }));
		expect(await screen.findByText('Нидерланды')).toBeInTheDocument();
		expect(screen.getByText('EXAMPLE-NET')).toBeInTheDocument();
		expect(screen.queryByText('Сеть')).toBeNull();
	});

	// Мутация: не смотреть на `public` → красный.
	it('у внутреннего адреса ссылки нет', () => {
		render(WhoIs, { props: { row: row({ public: undefined }) } });
		expect(screen.queryByRole('button', { name: 'Кто это' })).toBeNull();
	});

	// Мутация: показать слова модуля вместо своих → красный.
	it('отказ — с «Повторить», пустой ответ — словами', async () => {
		router({ [ASK]: { status: 502, body: { code: 'connections.whois_unavailable', message: 'узнать не удалось: timeout' } } });
		render(WhoIs, { props: { row: row() } });
		await fireEvent.click(screen.getByRole('button', { name: 'Кто это' }));
		expect(await screen.findByText(/Не удалось узнать: DNS роутера или справочник Team Cymru не ответил/)).toBeInTheDocument();
		router({ [ASK]: { body: {} } });
		await fireEvent.click(screen.getByRole('button', { name: 'Повторить' }));
		expect(await screen.findByText('Об этом адресе ничего не нашлось')).toBeInTheDocument();
	});
});

describe('ссылка «Добавить в маршрут»', () => {
	const link = () => screen.queryByRole('button', { name: 'Добавить в маршрут' });
	const drawer = (over: Partial<Row>) =>
		render(ConnDrawer, { props: { row: row(over), busy: new Set<string>(), onclose: vi.fn(), onkill: vi.fn(), onclient: vi.fn() } });

	// Мутация: показывать без компонента / без того, что добавить → красный.
	it('есть при работающем компоненте и имени или внешнем адресе', () => {
		drawer({});
		expect(link()).toBeNull();
		cleanup();
		installed.list = [{ name: 'shoes', state: 'running' }];
		drawer({ host: undefined, public: undefined });
		expect(link()).toBeNull();
		cleanup();
		drawer({ host: undefined });
		expect(link()).toBeInTheDocument();
	});
});

describe('окно: FIRC', () => {
	// Мутация: не убирать группы своих ответов → красный.
	it('добавляет сайт правилом с поддоменами и предлагает разорвать', async () => {
		const r = router(firc());
		const { onkill, onclose } = open('firc');
		await pick(/Видео/);
		expect(screen.queryByRole('radio', { name: /Свои ответы/ })).toBeNull();
		await add();
		await vi.waitFor(() => expect(onclose).toHaveBeenCalled());
		expect(r.posts()).toEqual([
			{ call: `POST ${F}/v1/groups/g1/rules?save=true`, body: { type: 'namespace', rule: 'video.example.com', enable: true } },
		]);
		expect(toast()?.message).toContain('после разрыва');
		(toast()?.action as { onclick: () => void }).onclick();
		expect(onkill).toHaveBeenCalled();
	});

	// Мутация: не искать повтор → красный.
	it('правило, которое уже есть, второй раз не пишется', async () => {
		const r = router(firc([{ id: 'r', type: 'namespace', rule: 'Video.example.com', enable: true }]));
		const { onclose } = open('firc');
		await pick(/Видео/);
		await add();
		await vi.waitFor(() => expect(onclose).toHaveBeenCalled());
		expect(r.posts()).toEqual([]);
	});

	// Мутация: выключенный повтор считать добавленным → красный.
	it('о выключенном правиле говорит в окне', async () => {
		const r = router(firc([{ id: 'r', type: 'subnet', rule: '203.0.113.17/32', enable: false }]));
		const { onclose } = open('firc', { host: undefined });
		await pick(/Видео/);
		await add();
		expect(await screen.findByRole('alert')).toHaveTextContent('но выключено');
		expect(onclose).not.toHaveBeenCalled();
		expect(r.posts()).toEqual([]);
	});

	// Мутация: читать группы и при выключенном → красный.
	it('выключенный FIRC: только подсказка', async () => {
		const r = router(firc([], false));
		open('firc');
		expect(await screen.findByText(/Маршрутизация выключена/)).toBeInTheDocument();
		expect(screen.queryByRole('button', { name: 'Добавить' })).toBeNull();
		expect(r.sent.map((s) => s.call)).toEqual([`GET ${F}/status`]);
	});
});

describe('окно: Shoes', () => {
	// Мутация: не гасить берущее всё / не говорить об условии / слать не то правило → красный.
	it('говорит об условии, берущее всё не даёт, шлёт правило как читал', async () => {
		const r = router(shoes());
		const { onclose } = open('shoes', { host: undefined });
		expect(await screen.findByRole('radio', { name: /Кино\s*только QUIC/ })).toBeEnabled();
		expect(screen.getByRole('radio', { name: /a\.example\s*условие по устройству задано не здесь/ })).toBeEnabled();
		expect(screen.getByRole('radio', { name: /берёт всё подряд/ })).toBeDisabled();
		await pick(/a\.example/);
		await add();
		await vi.waitFor(() => expect(onclose).toHaveBeenCalled());
		expect(r.posts()).toEqual([
			{ call: `POST ${S}/model/rule-match`, body: { index: 1, expected: RULES.rules[1], ipCidr: '203.0.113.17/32' } },
		]);
	});

	// Мутация: тот же итог и у выключенной → красный.
	it('выключенная маршрутизация: заработает после включения, разрывать не предлагает', async () => {
		router(shoes(false));
		const { onclose } = open('shoes');
		await pick(/Кино/);
		await add();
		await vi.waitFor(() => expect(onclose).toHaveBeenCalled());
		expect(toast()?.message).toContain('Заработает, когда включите маршрутизацию.');
		expect(toast()?.action).toBeUndefined();
	});

	// Мутация: нет слов для кода → красный.
	it('правила изменились — окно остаётся и говорит об этом', async () => {
		router(shoes(true, { status: 409, body: { code: 'shoes.rules_changed', message: 'the rules have changed' } }));
		const { onclose } = open('shoes');
		await pick(/Кино/);
		await add();
		expect(await screen.findByRole('alert')).toHaveTextContent('Не добавлено: правила изменились, откройте окно заново');
		expect(onclose).not.toHaveBeenCalled();
	});

	// Мутация: адрес и у внутреннего → красный.
	it('внутренний адрес не предлагается', async () => {
		router(shoes());
		open('shoes', { public: undefined });
		await screen.findByRole('radio', { name: /Сайт video/ });
		expect(screen.queryByRole('radio', { name: /^Адрес/ })).toBeNull();
	});
});
