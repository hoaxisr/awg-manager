// Загрузка локального архива стороннего компонента: проверка размера, отправка и отмена.
import { cancelPending, probeThirdPartyFile, THIRD_ARCHIVE_MAX_BYTES } from '$lib/api/coreModules';
import { m } from '$lib/i18n';

export const ARCHIVE_ACCEPT = '.tar.zst,.zst,application/zstd,application/octet-stream';

/** Файл, выбранный вне окна («Обновить из файла»): его забирает раздел сторонних, когда откроется. */
let handed: File | null = null;
export const handOver = (file: File): void => void (handed = file);
export const hasHanded = (): boolean => handed !== null;
export function takeHanded(): File | null {
	const file = handed;
	handed = null;
	return file;
}

export interface UploadHooks {
	maxLabel: string;
	run: (call: () => Promise<unknown>) => Promise<boolean>;
	onError: (error: Error) => void;
}

export class ThirdPartyUpload {
	uploading = $state(false);
	#abort: AbortController | null = null;

	async start(file: File, hooks: UploadHooks): Promise<void> {
		if (file.size === 0) {
			hooks.onError(new Error(m.components_third_file_empty()));
			return;
		}
		if (file.size > THIRD_ARCHIVE_MAX_BYTES) {
			hooks.onError(new Error(m.components_third_file_too_large({ max: hooks.maxLabel })));
			return;
		}
		const ac = new AbortController();
		this.#abort = ac;
		this.uploading = true;
		try {
			await hooks.run(async () => {
				try {
					await probeThirdPartyFile(file, ac.signal);
				} catch (e) {
					if (ac.signal.aborted) return;
					throw e;
				}
			});
		} finally {
			this.uploading = false;
			if (this.#abort === ac) this.#abort = null;
		}
	}

	cancel(reload: () => Promise<void>, onError: (error: unknown) => void): void {
		const ac = this.#abort;
		// Второе нажатие: отмена уже ушла.
		if (!ac) return;
		this.#abort = null;
		ac.abort();
		// На случай, если ядро уже успело принять поток или начать распаковку.
		void cancelPending()
			.catch(onError)
			.finally(() => void reload());
	}

	dispose(): void {
		this.#abort?.abort();
		this.#abort = null;
	}
}
