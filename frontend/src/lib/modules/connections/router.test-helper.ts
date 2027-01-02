// Поддельный роутер для тестов модуля.
import { vi } from 'vitest';

export type Reply = { status?: number; body?: unknown };
/** Роутер: подменён только `fetch`; ключ — «МЕТОД путь?запрос». */
export function router(replies: Record<string, Reply> = {}) {
	const sent: { call: string; body: unknown }[] = [];
	vi.stubGlobal(
		'fetch',
		vi.fn(async (input: string, init: RequestInit = {}) => {
			const url = new URL(input, 'http://router');
			const call = `${init.method ?? 'GET'} ${url.pathname}${url.search}`;
			sent.push({ call, body: typeof init.body === 'string' ? JSON.parse(init.body) : undefined });
			const reply = replies[call] ?? { status: 404, body: { code: 'not_found', message: call } };
			return new Response(reply.status === 204 ? null : JSON.stringify(reply.body ?? {}), { status: reply.status ?? 200 });
		}),
	);
	return { sent, posts: () => sent.filter((s) => s.call.startsWith('POST')) };
}
