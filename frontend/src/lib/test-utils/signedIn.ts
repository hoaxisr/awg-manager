export const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status });

/** Ответ ядра вошедшему на ручки входа и выхода; о прочих адресах — `undefined`. */
export function authAnswer(url: string): Response | undefined {
	if (url === '/api/auth/status') return json({ authenticated: true, who: { login: 'admin', method: 'router' }, methods: ['router'] });
	if (url === '/api/auth/logout') return new Response(null, { status: 204 });
}
