// Диагностика: тела — rust/crates/awgm-core/src/diag.rs.
import { coreFetch } from '$lib/api/core';

export type CheckState = 'ok' | 'warn' | 'fail' | 'skipped';

export interface DiagCheck {
	id: string;
	state: CheckState;
	/** Что именно вышло; слова к `id` и `code` — у панели. */
	code: string;
	args?: Record<string, string | number | null>;
}

/** Проверки роутера (`tunnel: null`) или туннеля; `checks: null` — ещё идут. */
export interface DiagGroup {
	tunnel: { id: string; name: string } | null;
	checks: DiagCheck[] | null;
}

/** Ответ ручки и событие потока `diagnostics`. */
export interface Diagnostics {
	state: 'idle' | 'running' | 'done';
	/** Секунды Unix. */
	startedAt: number | null;
	finishedAt: number | null;
	groups: DiagGroup[];
}

/** Всё, что панель добавляет к отчёту. */
export interface DiagClient {
	userAgent: string;
	language: string;
	viewport: string;
	theme: string;
}

export const getDiagnostics = () => coreFetch<Diagnostics>('/api/diagnostics');
/** Файл отчёта; панель в него не заглядывает. */
export const getReport = () => coreFetch<unknown>('/api/diagnostics/report');
/** `tunnel` — проверить только его. */
export const runDiagnostics = (what: { client: DiagClient } | { tunnel: string }) =>
	coreFetch<void>('/api/diagnostics/run', { method: 'POST', body: what });
