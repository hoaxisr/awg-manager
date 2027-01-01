// Состояние сервера (B25) словами и цветом — для строки списка и шапки страницы.
import { m } from '$lib/i18n';
import { reasonText } from '$lib/utils/failure';
import type { Reason, ServerMode, ServerState } from './types';

const VIEW = {
	running: { badge: 'ok', tone: 'success', text: () => m.m_awgserver_state_running() },
	stopped: { badge: 'off', tone: 'muted', text: () => m.m_awgserver_state_stopped() },
	missing: { badge: 'err', tone: 'danger', text: () => m.m_awgserver_state_missing() },
	mismatch: { badge: 'warn', tone: 'warning', text: () => m.m_awgserver_state_mismatch() },
	unknown: { badge: 'warn', tone: 'warning', text: () => m.m_awgserver_state_unknown() },
} as const;

export const modeName = (mode: ServerMode): string => (mode === 'wireguard' ? 'WireGuard' : `AmneziaWG ${mode}`);

export const serverState = (state: ServerState) => VIEW[state];

/** Почему состояние неизвестно — словами, как прочие отказы панели. */
export const serverReason = (reason: Reason | undefined): string | undefined =>
	reason && reasonText(new Error(reason.message));

/** «Не совпадает» модуль отдаёт вместо «работает»/«выключен»: переключатель считает такой сервер включённым. */
export const serverOn = (state: ServerState): boolean => state === 'running' || state === 'mismatch';
