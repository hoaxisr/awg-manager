// Состояние страницы «Обновления и компоненты»: список, каталог и ход установки.
import { onCoreStream } from '$lib/api/coreBridge';
import { getCatalog, listModules, type CatalogView, type ModuleRow, type Progress } from '$lib/api/coreModules';
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import type { Third } from './view';

export class ComponentsState {
	list = $state.raw<ModuleRow[] | null>(null);
	catalog = $state.raw<CatalogView | null>(null);
	/** Отказ первой загрузки: показать нечего. */
	loadError = $state.raw<unknown>(null);
	/** Отказ перечитывания: прежние данные на месте, но могли устареть. */
	reloadError = $state.raw<unknown>(null);
	progress = $state.raw<Progress | null>(null);
	third = $state.raw<Third>();

	#sent = 0;
	#shown = 0;
	/** Последний запрос, ушедший до получения хода. */
	#beforeProgress = 0;

	/** Загрузка и подписки; возвращает остановку. */
	start(): () => void {
		const off = [
			onResourceInvalidated('modules', () => void this.reload()),
			onCoreStream('modules:progress', (data) => {
				this.progress = data as Progress;
				this.#beforeProgress = this.#sent;
			}),
		];
		document.addEventListener('visibilitychange', this.#onVisibility);
		void this.reload();
		return () => {
			for (const fn of off) fn();
			document.removeEventListener('visibilitychange', this.#onVisibility);
		};
	}

	async reload(): Promise<void> {
		const my = ++this.#sent;
		try {
			const [list, catalog] = await Promise.all([listModules(), getCatalog()]);
			// Показан ответ более позднего запроса.
			if (my < this.#shown) return;
			this.#shown = my;
			this.list = list;
			this.catalog = catalog;
			if (catalog.pending) this.third = catalog.pending;
			else if (catalog.operation?.kind === 'probe') this.third = null;
			this.loadError = null;
			if (my === this.#sent) this.reloadError = null;
			// Ответ на запрос, ушедший раньше хода, мог его операции ещё не видеть.
			if (!catalog.operation && my > this.#beforeProgress) this.progress = null;
		} catch (e) {
			// За отказавшим запросом идёт следующий — решит он.
			if (my !== this.#sent) return;
			if (this.catalog) this.reloadError = e;
			else this.loadError = e;
		}
	}

	#onVisibility = (): void => {
		if (document.visibilityState === 'visible') void this.reload();
	};
}
