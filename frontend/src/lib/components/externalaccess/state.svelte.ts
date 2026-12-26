// Состояние страницы «Доступ из интернета»: два списка грузятся и отказывают порознь.
import { listModules, type ModuleRow } from '$lib/api/coreModules';
import { listPorts, listPublications, type PortRow, type Publications } from '$lib/api/externalAccess';
import { onResourceInvalidated } from '$lib/stores/storeRegistry';

class Loaded<T> {
	data = $state.raw<T | null>(null);
	/** Отказ последнего чтения; прежние данные остаются. */
	error = $state.raw<unknown>(null);
	#sent = 0;

	constructor(private readonly get: () => Promise<T>) {}

	async reload(): Promise<void> {
		const my = ++this.#sent;
		try {
			const data = await this.get();
			// Обгоняющий запрос решит сам.
			if (my !== this.#sent) return;
			this.data = data;
			this.error = null;
		} catch (e) {
			if (my === this.#sent) this.error = e;
		}
	}
}

export class AccessState {
	ports = new Loaded<PortRow[]>(listPorts);
	names = new Loaded<Publications>(listPublications);
	/** Только названия и ссылки: отказ не показываем, остаются имена. */
	modules = new Loaded<ModuleRow[]>(listModules);

	/** Загрузка и подписки; возвращает остановку. */
	start(): () => void {
		const off = [
			onResourceInvalidated('ports', () => void this.ports.reload()),
			onResourceInvalidated('publications', () => void this.names.reload()),
			// «Компонент остановлен» ядро объявляет только этим ключом.
			onResourceInvalidated('modules', () => {
				void this.modules.reload();
				void this.names.reload();
			}),
		];
		document.addEventListener('visibilitychange', this.#onVisibility);
		this.#reloadAll();
		return () => {
			for (const fn of off) fn();
			document.removeEventListener('visibilitychange', this.#onVisibility);
		};
	}

	#reloadAll(): void {
		void this.ports.reload();
		void this.names.reload();
		void this.modules.reload();
	}

	#onVisibility = (): void => {
		if (document.visibilityState === 'visible') this.#reloadAll();
	};
}
