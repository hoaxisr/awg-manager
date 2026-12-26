// Вход в ядро 3.0 (panel.md B15–B18). Вход панели 2.x — stores/auth.ts, живёт отдельно.
import { writable } from 'svelte/store';
import { ApiError, abortInFlight, authGeneration, authRenewed, coreFetch, onAuthLoss, type AuthLoss } from '$lib/api/core';
import { m } from '$lib/i18n';

export type AuthMethod = 'router' | 'entware';

interface Who {
	login: string;
	method: AuthMethod;
}

interface CoreAuthState {
	/** Ядро уже спрашивали. До этого не показывать ни страницу, ни форму. */
	checked: boolean;
	authenticated: boolean;
	login: string | null;
	method: AuthMethod | null;
	/** Способы, которые есть на этом роутере; пусто — ядро их ещё не назвало. */
	methods: AuthMethod[];
	/** Почему вход кончился сам; после «Выйти» и до первого входа — null. */
	lost: AuthLoss | null;
}

function createCoreAuth() {
	const { subscribe, update } = writable<CoreAuthState>({
		checked: false,
		authenticated: false,
		login: null,
		method: null,
		methods: [],
		lost: null,
	});

	const signedOut = { authenticated: false, login: null, method: null };

	// Запоздавшие 401 причину не меняют: форма уже показана.
	onAuthLoss((why) => update((s) => (s.authenticated ? { ...s, ...signedOut, lost: why } : s)));

	return {
		subscribe,

		/** Вошёл ли. Отказ — ядро не ответило: тогда прежнее состояние остаётся, обрыв связи — не выход. */
		async check(): Promise<boolean> {
			const askedIn = authGeneration();
			try {
				const r = await coreFetch<{ authenticated: boolean; who?: Who; methods?: AuthMethod[] }>('/api/auth/status');
				// Без способов отвечает панель 2.x: войти через неё нельзя, но вошедшему страница открыта.
				if (!r?.authenticated && !Array.isArray(r?.methods)) throw new ApiError('bad_response', m.api_server_error({ status: 200 }), 200);
				// Пока ждали, пользователь вошёл: ответ — о прежней сессии.
				if (askedIn !== authGeneration()) return true;
				update((s) => ({
					checked: true,
					authenticated: r.authenticated,
					login: r.who?.login ?? null,
					method: r.who?.method ?? null,
					methods: r.methods ?? s.methods,
					lost: r.authenticated ? null : s.authenticated ? 'session_expired' : s.lost,
				}));
				return r.authenticated;
			} catch (e) {
				update((s) => ({ ...s, checked: true }));
				throw e;
			}
		},

		async login(login: string, password: string, method: AuthMethod): Promise<void> {
			const who = await coreFetch<Who>('/api/auth/login', { method: 'POST', body: { login, password, method } });
			authRenewed();
			update((s) => ({ ...s, authenticated: true, login: who.login, method: who.method, lost: null }));
		},

		/** Отказ — сессия на роутере осталась, и состояние прежнее. */
		async logout(): Promise<void> {
			await coreFetch('/api/auth/logout', { method: 'POST' });
			abortInFlight();
			update((s) => ({ ...s, ...signedOut, lost: null }));
		},
	};
}

export const coreAuth = createCoreAuth();

/** На странице форма входа ядра: оболочка без меню, как до входа. Ставит CoreLogin. */
export const coreLoginShown = writable(false);
