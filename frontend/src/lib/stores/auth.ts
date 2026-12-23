import { m } from '$lib/i18n';
import { writable, derived } from 'svelte/store';
import { browser } from '$app/environment';
import { api } from '$lib/api/client';
import { failure } from '$lib/utils/failure';
import type { LoginMethod } from '$lib/types';

interface AuthState {
	authenticated: boolean;
	authDisabled: boolean;
	login: string | null;
	loading: boolean;
	error: string | null;
}

function createAuthStore() {
	const { subscribe, set, update } = writable<AuthState>({
		authenticated: false,
		authDisabled: false,
		login: null,
		loading: true,
		error: null
	});

	// Setup 401 handler to auto-logout on session expiry
	if (browser) {
		api.setUnauthorizedHandler(() => {
			update((s) => {
				// Only show "session expired" if user was previously authenticated.
				// If not authenticated yet (e.g. on login page), just ignore the 401.
				if (!s.authenticated) return s;
				return {
					authenticated: false,
					authDisabled: false,
					login: null,
					loading: false,
					error: m.api_session_expired()
				};
			});
		});
	}

	return {
		subscribe,

		async checkStatus() {
			if (!browser) return;

			// Skip auth in dev mode
			if (import.meta.env.DEV) {
				set({
					authenticated: true,
					authDisabled: false,
					login: 'dev',
					loading: false,
					error: null
				});
				return;
			}

			update((s) => ({ ...s, loading: true, error: null }));

			try {
				const status = await api.getAuthStatus();
				set({
					authenticated: status.authenticated,
					authDisabled: status.authDisabled ?? false,
					login: status.login || null,
					loading: false,
					error: null
				});
			} catch (e) {
				update((s) => ({
					...s,
					authenticated: false,
					authDisabled: false,
					login: null,
					loading: false,
					error: null
				}));
			}
		},

		async login(login: string, password: string, method: LoginMethod) {
			// loading не трогаем: по нему страница прячет форму, и введённое пропало бы.
			update((s) => ({ ...s, error: null }));

			try {
				const result = await api.login(login, password, method);
				update((s) => ({
					...s,
					authenticated: true,
					authDisabled: false,
					login: result.login,
					loading: false,
					error: null
				}));
				return true;
			} catch (e) {
				const { reason } = failure(e);
				update((s) => ({ ...s, error: reason[0].toUpperCase() + reason.slice(1) }));
				return false;
			}
		},

		async logout() {
			api.abortAll();
			try {
				await api.logout();
			} catch {
				// Ignore logout errors
			}
			update((s) => ({
				...s,
				authenticated: false,
				authDisabled: false,
				login: null,
				loading: false,
				error: null
			}));
		},

		clearError() {
			update((s) => ({ ...s, error: null }));
		}
	};
}

export const auth = createAuthStore();
/**
 * Нажата «Выйти»: `/logout` выводит только тогда, а не при любом открытии адреса.
 * В памяти вкладки: после загрузки по адресу признака нет.
 */
export const logoutRequest = { pending: false };
export const isAuthenticated = derived(auth, ($auth) => $auth.authenticated);
export const isLoading = derived(auth, ($auth) => $auth.loading);
