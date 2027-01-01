// Общее у тестов с подменённым `fetch`: разбор запроса к модулю и ответ.
export const json = (body: unknown, code = 200) => new Response(JSON.stringify(body), { status: code });

/** Путь без префикса модуля и тело; изменяющие запросы складываются в `sent`. */
export function request(url: string, init: RequestInit, sent: [string, unknown][]): { path: string; body: ReturnType<typeof JSON.parse> } {
	const path = url.replace('/api/m/freevpn', '').replace(/\?.*/, '');
	const body = init.body ? JSON.parse(String(init.body)) : undefined;
	if (init.method !== 'GET') sent.push([path, body]);
	return { path, body };
}
