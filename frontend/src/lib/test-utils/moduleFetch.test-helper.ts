import { vi } from 'vitest';

/**
 * Ответы модуля для тестов страниц: подменён только `fetch`. `gets` — ответы по пути от `/api/m/<module>`,
 * тест их меняет; `sent` — изменяющие запросы.
 */
export function moduleFetch(module: string, gets: Record<string, unknown>) {
	/** Ответы изменяющим запросам по «МЕТОД путь»; нет — 204. Ответ расходуется. */
	const replies: Record<string, [number, unknown][]> = {};
	const sent: [string, string, unknown][] = [];
	const asked: string[] = [];
	vi.stubGlobal(
		'fetch',
		vi.fn(async (url: string, init: RequestInit = {}) => {
			const path = url.replace(`/api/m/${module}`, '');
			if (init.method && init.method !== 'GET') {
				sent.push([init.method, path, init.body ? JSON.parse(init.body as string) : undefined]);
				const reply = replies[`${init.method} ${path}`]?.shift();
				return reply ? new Response(JSON.stringify(reply[1]), { status: reply[0] }) : new Response(null, { status: 204 });
			}
			// Оболочка спрашивает и своё (`/api/modules`): в счёт идут только запросы модуля.
			if (url.startsWith('/api/m/')) asked.push(path);
			const key = path.split('?')[0];
			return key in gets
				? new Response(JSON.stringify(gets[key]))
				: new Response(JSON.stringify({ code: 'not_found', message: 'нет' }), { status: 404 });
		}),
	);
	return { gets, sent, asked, replies };
}
