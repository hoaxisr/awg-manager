// Черновик карточки: поля, какими пришли, и набранное поверх; сохранение и отказ.
import { untrack } from 'svelte';
import { isDirty, mergeForm } from './formDraft';

export class Draft<F extends object> {
	/** Поля, какими они пришли: от них считаются правки. */
	base = $state<F | null>(null);
	form = $state<F | null>(null);
	saving = $state(false);
	/** Отказ на последнее сохранение. */
	refused = $state.raw<unknown>(null);
	readonly dirty = $derived(!!this.form && !!this.base && isDirty(this.form, this.base));

	/** Звать при создании компонента. Свежие данные не затирают ввод: обновляются только нетронутые поля. */
	constructor(fresh: () => F | undefined) {
		$effect(() => {
			const next = fresh();
			if (!next) return;
			untrack(() => {
				if (this.form) mergeForm(this.form, this.base!, next);
				else this.reset(next);
			});
		});
	}

	reset(to: F): void {
		this.base = { ...to };
		this.form = { ...to };
	}

	discard = (): void => {
		this.form = { ...this.base! };
	};

	/** Отправленное стало основой; набранное во время запроса остаётся. */
	accept(sent: F, stored: F = sent): void {
		mergeForm(this.form!, sent, stored);
		this.base = { ...stored };
	}

	async write(job: () => Promise<void>): Promise<void> {
		this.saving = true;
		this.refused = null;
		try {
			await job();
		} catch (e) {
			this.refused = e;
		} finally {
			this.saving = false;
		}
	}
}
