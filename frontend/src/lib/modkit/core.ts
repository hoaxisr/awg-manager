// Вместо `$lib/api/core`: запросы шлёт панель, 401 обрабатывает она же.
import { ApiError as PanelError, client, type CoreInit } from '../api/core';
import { ctx } from './ctx';

/** Отказ бросает панель, и класс у него — её: узнаётся по имени. */
export class ApiError extends PanelError {
	static [Symbol.hasInstance](e: unknown): boolean {
		return e instanceof Error && e.name === 'ApiError';
	}
}

const METHODS: Record<string, 'post' | 'put' | 'patch' | 'del'> = { POST: 'post', PUT: 'put', PATCH: 'patch', DELETE: 'del' };

export async function coreFetch<T>(path: string, { method = 'GET', body, signal, maxBytes, ...rest }: CoreInit = {}): Promise<T> {
	// Панель этого страницам не даёт; промолчать — значит потерять отмену или предел.
	if (signal || maxBytes !== undefined) throw new Error('signal and maxBytes are not available to component pages');
	const { core } = ctx();
	if (method === 'GET') return rest.text ? ((await core.text(path)) as T) : core.get<T>(path);
	return core[METHODS[method]]<T>(path, body, rest);
}

export const apiFor = (module: string) => ({
	...client(coreFetch, (p) => `/api/m/${module}${p}`),
	sse: (...args: Parameters<ReturnType<typeof ctx>['api']['sse']>) => ctx().api.sse(...args),
	ws: (p: string) => ctx().api.ws(p),
});
