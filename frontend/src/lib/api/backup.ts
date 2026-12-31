// Резервная копия настроек ядра и компонентов (docs/rust/behavior/backup.md).
import { coreFetch } from './core';
import type { L10n, OpError } from './coreModules';

/** Предел размера архива (`ARCHIVE_MAX` в ядре): 4 МиБ. */
export const ARCHIVE_MAX_BYTES = 4 * 1024 * 1024;

export interface BackupPart {
	/** `core` или имя компонента. */
	id: string;
	title?: L10n;
	state: 'pending' | 'running' | 'restored' | 'skipped' | 'failed';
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

export const getBackup = () => coreFetch<BackupView>('/api/backup');

/** Архив — текстом: он уходит в файл как есть. */
export const exportBackup = () => coreFetch<string>('/api/backup/export', { method: 'POST', text: true });

export const checkBackup = (file: Blob) => coreFetch<BackupPreview>('/api/backup/check', { method: 'POST', body: file });

/** `deletes` — туннели, с удалением которых согласился человек; ядро сверяет со своим списком. */
export function restoreBackup(file: Blob, deletes: string[]): Promise<void> {
	const query = deletes.length ? `?deletes=${[...deletes].sort().join(',')}` : '';
	return coreFetch<void>(`/api/backup/restore${query}`, { method: 'POST', body: file });
}
