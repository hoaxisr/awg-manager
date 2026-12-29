// Подписка перед сохранением (B78, B79). Модуль держит один скачанный состав и может его забыть
// (`shoes.preview_gone`): тогда скачиваем заново, и человек видит новый состав раньше, чем сохранить.
import { ApiError } from '$lib/api/core';
import { latest } from '$lib/utils/latest';
import { postPreview, type Condition, type Preview, type PreviewRequest } from './api';

const gone = (e: unknown) => e instanceof ApiError && e.code === 'shoes.preview_gone';

export class SourcePreview {
	result = $state.raw<Preview | null>(null);
	error = $state.raw<unknown>(null);

	#request: PreviewRequest;
	/** Следующий запрос — другие условия для уже скачанного. */
	#kept: string | null = null;

	constructor(request: PreviewRequest) {
		this.#request = request;
	}

	#ask = latest(
		async () => {
			const { keep = [], drop = [] } = this.#request;
			if (this.#kept !== null) {
				try {
					return await postPreview({ preview: this.#kept, keep, drop });
				} catch (e) {
					if (!gone(e)) throw e;
				}
			}
			return postPreview(this.#request);
		},
		(result) => {
			this.result = result;
			this.error = null;
		},
		(e) => (this.error = e),
	);

	download(): Promise<void> {
		this.#kept = null;
		return this.#ask();
	}

	/** Другие условия — без новой загрузки, пока модуль помнит состав. */
	filter(keep: Condition[], drop: Condition[]): Promise<void> {
		this.#request = { ...this.#request, keep, drop };
		this.#kept = this.result?.preview ?? null;
		return this.#ask();
	}

	/** `false` — состав забыт и скачан заново: сохранить ещё раз. Остальные отказы идут вызывающему. */
	async save(send: (preview: string) => Promise<unknown>): Promise<boolean> {
		if (!this.result) return false;
		try {
			await send(this.result.preview);
			return true;
		} catch (e) {
			if (!gone(e)) throw e;
			await this.download();
			return false;
		}
	}
}
