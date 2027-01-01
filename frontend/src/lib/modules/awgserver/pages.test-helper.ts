// Ответы роутера для тестов страниц: подменён только `fetch`.
import { tick } from 'svelte';
import { vi } from 'vitest';
import { moduleFetch } from '$lib/test-utils/moduleFetch.test-helper';
import type { PeerView, ServerRow, ServerView } from './types';

/** Потоки модуля: `jsdom` своего `EventSource` не имеет. */
export class Source extends EventTarget {
	static open: Source[] = [];
	onerror: (() => void) | null = null;
	constructor(readonly url: string) {
		super();
		Source.open.push(this);
	}
	close() {
		Source.open = Source.open.filter((s) => s !== this);
	}
	send(name: string, data: unknown) {
		this.dispatchEvent(new MessageEvent(name, { data: JSON.stringify(data) }));
	}
}

export const row = (over: Partial<ServerRow> = {}): ServerRow => ({
	id: 's-1',
	name: 'Дом',
	port: 51820,
	address: '10.8.0.1',
	prefix: 24,
	peers: 4,
	state: 'running',
	...over,
});

export const peer = (id: string, name: string, over: Partial<PeerView> = {}): PeerView => ({
	id,
	name,
	publicKey: 'k',
	address: `10.8.0.${id.slice(1)}`,
	enabled: true,
	hasSecret: true,
	dns: [],
	allowedIps: [],
	remoteSubnets: [],
	...over,
});

export const view = (over: Partial<ServerView> = {}): ServerView => ({
	id: 's-1',
	name: 'Дом',
	mode: '3.1',
	address: '10.8.0.1',
	prefix: 24,
	port: 51820,
	mtu: 1376,
	publicKey: 'k',
	asc: {},
	dns: [],
	nat: 'full',
	lanSegments: [],
	clientsAccess: false,
	state: 'running',
	peers: [peer('p2', 'Телефон'), peer('p3', 'Ноутбук')],
	...over,
});

/** Ответы `fetch` разошлись по разметке (настоящие таймеры). */
export async function settle() {
	for (let i = 0; i < 5; i++) {
		await new Promise((r) => setTimeout(r));
		await tick();
	}
}

/** `gets` — ответы по пути от `/api/m/awgserver`, тест их меняет; `sent` — изменяющие запросы. */
export function router(given: Record<string, unknown>) {
	Source.open = [];
	vi.stubGlobal('EventSource', Source);
	// Серверов из Keenetic нет, пока тест их не дал.
	return moduleFetch('awgserver', { '/foreign': [], ...given });
}
