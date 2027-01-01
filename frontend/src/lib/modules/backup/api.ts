// Резервная копия настроек ядра и компонентов (rust/crates/awgm-mod-backup/BEHAVIOR.md).
import { apiFor } from '$lib/api/core';
import type { L10n, OpError } from '$lib/api/coreModules';

const api = apiFor('backup');

/** Предел размера архива (`ARCHIVE_MAX` в awgm-proto): 4 МиБ. */
export const ARCHIVE_MAX_BYTES = 4 * 1024 * 1024;

export interface BackupPart {
	/** `core` или имя компонента. */
	id: string;
	title?: L10n;
	/** `unknown` — связь прервалась посреди части. */
	state: 'pending' | 'running' | 'restored' | 'skipped' | 'failed' | 'unknown';
	reason?: OpError;
}

export interface BackupView {
	operation: { kind: 'export' | 'restore'; parts: BackupPart[] } | null;
	last: { finishedAt: number; exportedAt: number; parts: BackupPart[] } | null;
}

export interface Named {
	id: string;
	name: string;
}

export interface BackupPreview {
	exportedAt: number;
	coreVersion: string;
	tunnels: number;
	deletes: Named[];
	restarts: Named[];
	modules: { name: string; title: L10n; verdict: 'restore' | 'skip'; reason?: OpError }[];
}

export const getBackup = () => api.get<BackupView>('/state');

/** Архив — текстом: он уходит в файл как есть. */
export const exportBackup = () => api.post<string>('/export', undefined, { text: true });

export const checkBackup = (file: Blob) => api.post<BackupPreview>('/check', file);

/** `deletes` — туннели, с удалением которых согласился человек; компонент сверяет с нынешним списком. */
export function restoreBackup(file: Blob, deletes: string[]): Promise<void> {
	const query = deletes.length ? `?deletes=${[...deletes].sort().join(',')}` : '';
	return api.post<void>(`/restore${query}`, file);
}
