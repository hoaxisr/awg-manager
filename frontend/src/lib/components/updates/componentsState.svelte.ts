// Состояние страницы «Обновления и компоненты»: список, каталог и ход установки.
import { onCoreStream } from '$lib/api/coreBridge';
import { getCatalog, listModules, type CatalogView, type ModuleRow, type Progress } from '$lib/api/coreModules';
import { onResourceInvalidated } from '$lib/stores/storeRegistry';

export class ComponentsState {
	list = $state.raw<ModuleRow[] | null>(null);
	catalog = $state.raw<CatalogView | null>(null);
	/** Отказ первой загрузки; отказ перечитывания оставляет прежние данные. */
	loadError = $state.raw<unknown>(null);
	progress = $state.raw<Progress | null>(null);

	#sent = 0;
	#shown = 0;

	/** Загрузка и подписки; возвращает остановку. */
	start(): () => void {
		const off = [
			onResourceInvalidated('modules', () => void this.reload()),
			onCoreStream('modules:progress', (data) => {
				this.progress = data as Progress;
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
			this.loadError = null;
			if (!catalog.operation) this.progress = null;
		} catch (e) {
			// За отказавшим запросом идёт следующий — решит он.
			if (my === this.#sent && !this.catalog) this.loadError = e;
		}
	}

	#onVisibility = (): void => {
		if (document.visibilityState === 'visible') void this.reload();
	};
}
