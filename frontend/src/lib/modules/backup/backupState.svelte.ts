// Состояние страницы «Резервное копирование»: ход и итог от компонента, выбранный файл и что в копию не вошло.
import { ApiError } from '$lib/api/core';
import { ARCHIVE_MAX_BYTES, checkBackup, exportBackup, getBackup, restoreBackup, type BackupPreview, type Named } from './api';
import type { L10n, OpError } from '$lib/api/coreModules';
import { m } from '$lib/i18n';
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import { downloadText } from '$lib/utils/download';
import { Loaded } from '$lib/utils/loaded.svelte';
import { onTabVisible } from '$lib/utils/onTabVisible';
import { Request } from '$lib/utils/request.svelte';

/** Что не вошло в копию: компонент целиком или только его внешние файлы. */
export interface LeftOut {
	name: string;
	/** У пропущенного целиком названия в копии нет. */
	title?: L10n;
	filesOnly: boolean;
	reason: OpError;
}

interface Exported {
	skipped?: { module: string; reason: OpError }[];
	modules?: Record<string, { title: L10n; filesSkipped?: OpError }>;
}

export function leftOut({ skipped = [], modules = {} }: Exported): LeftOut[] {
	const whole = skipped.map(({ module, reason }): LeftOut => ({ name: module, filesOnly: false, reason }));
	const files = Object.entries(modules).flatMap(([name, { title, filesSkipped }]): LeftOut[] =>
		filesSkipped ? [{ name, title, filesOnly: true, reason: filesSkipped }] : [],
	);
	return [...whole, ...files];
}

function save(text: string): void {
	const d = new Date();
	const two = (n: number) => String(n).padStart(2, '0');
	downloadText(`awgm-backup-${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}.json`, text, 'application/json');
}

export class BackupState {
	view = new Loaded(getBackup);
	/** Выбранный файл и что с ним сделает восстановление: открыто окно подтверждения. */
	pick = $state.raw<{ file: File; preview: BackupPreview } | null>(null);
	/** Копия готова, но не вся: ждёт согласия сохранить. */
	partial = $state.raw<{ text: string; left: LeftOut[] } | null>(null);
	/** Список удаляемых изменился, пока окно было открыто. */
	changed = $state(false);
	saving = new Request();
	checking = new Request();
	restoring = new Request();

	/** Загрузка и подписки; возвращает остановку. */
	start(): () => void {
		const reload = () => void this.view.reload();
		const off = [onResourceInvalidated('backup.state', reload), onTabVisible(reload)];
		reload();
		return () => {
			for (const fn of off) fn();
		};
	}

	async export(): Promise<void> {
		await this.saving.run(async () => {
			const text = await exportBackup();
			const left = leftOut(JSON.parse(text) as Exported);
			if (left.length) this.partial = { text, left };
			else save(text);
		});
	}

	savePartial(): void {
		if (this.partial) save(this.partial.text);
		this.partial = null;
	}

	/** Выбор файла только проверяет его: восстановление — по кнопке в окне. */
	async choose(file: File): Promise<void> {
		this.pick = null;
		this.changed = false;
		this.restoring.error = null;
		if (file.size > ARCHIVE_MAX_BYTES) {
			this.checking.error = new ApiError('body_too_large', m.m_backup_too_large(), 413);
			return;
		}
		await this.checking.run(async () => {
			const preview = await checkBackup(file);
			this.pick = { file, preview };
		});
	}

	cancel(): void {
		this.pick = null;
		this.restoring.error = null;
	}

	async restore(): Promise<void> {
		const pick = this.pick;
		if (!pick) return;
		await this.restoring.run(async () => {
			try {
				await restoreBackup(pick.file, pick.preview.deletes.map((t) => t.id));
			} catch (e) {
				const now = e instanceof ApiError && e.status === 409 ? (e.details?.deletes as Named[] | undefined) : undefined;
				if (!now) throw e;
				// Новый список показывается, а согласие на него — новым нажатием.
				this.pick = { file: pick.file, preview: { ...pick.preview, deletes: now } };
				this.changed = true;
				return;
			}
			this.pick = null;
			await this.view.reload();
		});
	}
}
