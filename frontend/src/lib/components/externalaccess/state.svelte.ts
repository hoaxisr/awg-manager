// Состояние страницы «Доступ из интернета»: два списка грузятся и отказывают порознь.
import { listPorts, listPublications, type PortRow, type Publications } from '$lib/api/externalAccess';
import { getListen } from '$lib/api/listen';
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import { Loaded } from '$lib/utils/loaded.svelte';
import { NameRetry } from './nameRetry.svelte';

export class AccessState {
	ports = new Loaded<PortRow[]>(listPorts);
	names = new Loaded<Publications>(listPublications);
	retry = new NameRetry(this.names);
	/** Только чтобы узнать записи роутера, ведущие на панель: отказ не показываем. */
	listen = new Loaded(getListen);

	/** Загрузка и подписки; возвращает остановку. */
	start(): () => void {
		const off = [
			onResourceInvalidated('ports', () => void this.ports.reload()),
			onResourceInvalidated('publications', () => void this.names.reload()),
			onResourceInvalidated('listen', () => void this.listen.reload()),
			// «Компонент остановлен» ядро объявляет только этим ключом.
			onResourceInvalidated('modules', () => void this.names.reload()),
		];
		this.#reloadAll();
		return () => {
			for (const fn of off) fn();
		};
	}

	#reloadAll(): void {
		void this.ports.reload();
		void this.names.reload();
		void this.listen.reload();
	}
}
