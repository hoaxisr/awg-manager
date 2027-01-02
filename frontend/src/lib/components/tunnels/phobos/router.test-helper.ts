// Подмена `fetch` для тестов PhobosWG: ответы по «МЕТОД путь», все запросы — в журнале. Перехватываются и
// запросы ядра, и запросы компонента.
import { vi } from 'vitest';
import type { ModuleRow } from '$lib/api/coreModules';
import type { Engine, Row } from './api';

type Answer = unknown | ((body: unknown) => unknown);
export interface Sent {
	call: string;
	body: unknown;
}

export class Refusal {
	constructor(
		readonly status: number,
		readonly code: string,
		readonly details?: Record<string, unknown>,
	) {}
}

export function router(routes: Record<string, Answer>) {
	const sent: Sent[] = [];
	vi.stubGlobal(
		'fetch',
		vi.fn(async (path: string, init: { method?: string; body?: string } = {}) => {
			const call = `${init.method ?? 'GET'} ${path.split('?')[0]}`;
			const body = init.body === undefined ? undefined : (JSON.parse(init.body) as unknown);
			sent.push({ call, body });
			// Неизвестное не отвечает: карточке нужны не все соседи.
			if (!(call in routes)) return new Promise<Response>(() => {});
			const route = routes[call];
			const answer = typeof route === 'function' ? (route as (b: unknown) => unknown)(body) : route;
			if (answer instanceof Refusal)
				return new Response(JSON.stringify({ code: answer.code, message: 'отказ сервера', details: answer.details }), {
					status: answer.status,
				});
			return new Response(answer === undefined ? null : JSON.stringify(answer), { status: answer === undefined ? 204 : 200 });
		}),
	);
	return {
		sent,
		calls: (prefix = '') => sent.filter((s) => s.call.includes(prefix)),
	};
}

export const moduleRow = (state: ModuleRow['state'] = 'running'): ModuleRow => ({
	name: 'phobos',
	source: 'catalog',
	title: { ru: 'PhobosWG', en: 'PhobosWG' },
	description: { ru: '', en: '' },
	state,
	actions: [],
	menu: [],
	ui: { routes: [] },
});

export const row = (over: Partial<Row> = {}): Row => ({
	id: 't-aaaaaa',
	name: 'Дом',
	server: 'vpn.example.net:51824',
	endpoint: '203.0.113.5:51824',
	relayPort: 13255,
	hasKey: true,
	masking: 'STUN',
	idleTimeout: null,
	inTimeout: null,
	maxDummy: null,
	obfuscateBytes: null,
	mediaPt: null,
	mediaSsrc: null,
	mediaClock: null,
	state: 'running',
	reason: null,
	reasonCode: null,
	...over,
});

export const state = (tunnels: Row[], engine: Partial<Engine> = {}) => ({
	engine: { version: '1.5.0', state: 'ready', ...engine },
	tunnels,
});
