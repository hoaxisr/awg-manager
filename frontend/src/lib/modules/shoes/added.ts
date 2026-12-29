// Добавленное окном из того, что ещё не применено (открытое правило, окно готовых наборов): отменили — не остаётся.
import type { Draft } from './model';
import type { ShoesPage } from './state.svelte';

export class Added {
	/** Черновик до первого добавления. */
	#before: Draft | null = null;
	#page: Pick<ShoesPage, 'draft' | 'edit'>;

	constructor(page: Pick<ShoesPage, 'draft' | 'edit'>) {
		this.#page = page;
	}

	keep(d: Draft): void {
		this.#before ??= d;
	}

	/** Применено: добавленное остаётся. */
	accept(): void {
		this.#before = null;
	}

	undo(): void {
		if (this.#before && this.#before !== this.#page.draft) this.#page.edit(this.#before);
		this.#before = null;
	}
}
