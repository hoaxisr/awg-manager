// Общее для сторов страниц FIRC: чтение по событиям модуля и свои действия по одному на ключ.
import { onResourceInvalidated } from '$lib/stores/storeRegistry';

export abstract class FircStore {
	/** Отказ своей правки. */
	actionError = $state.raw<unknown>(null);
	/** Ключи того, что сейчас пишется. */
	pending = $state.raw<ReadonlySet<string>>(new Set());

	abstract load: () => Promise<void>;

	start(): () => void {
		void this.load();
		const off = [
			onResourceInvalidated('firc.data', () => void this.load()),
			onResourceInvalidated('firc.status', () => void this.load()),
		];
		return () => off.forEach((stop) => stop());
	}

	/** Отказ — в `actionError`; после любого исхода всё перечитывается. */
	protected async act(key: string, job: () => Promise<unknown>): Promise<void> {
		if (this.pending.has(key)) return;
		this.pending = new Set([...this.pending, key]);
		this.actionError = null;
		try {
			await job();
		} catch (e) {
			this.actionError = e;
		}
		await this.load();
		this.pending = new Set([...this.pending].filter((x) => x !== key));
	}
}
