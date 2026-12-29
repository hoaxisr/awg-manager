// Список прокси: перечитывается по событиям модуля и по возврату на вкладку; опроса нет.
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import { latest } from '$lib/utils/latest';
import { onTabVisible } from '$lib/utils/onTabVisible';
import { listProxies, type Proxy } from './api';

export class ProxiesStore {
	/** `null` — список ещё не получен. */
	list = $state.raw<Proxy[] | null>(null);
	/** Отказ последнего чтения; прежний список остаётся. */
	error = $state.raw<unknown>(null);

	load = latest(
		listProxies,
		(list) => {
			this.list = list;
			this.error = null;
		},
		(e) => (this.error = e),
	);

	/** Первая загрузка и подписки; возвращает снятие. */
	start(): () => void {
		const off = [
			onResourceInvalidated('shoes.proxies', () => void this.load()),
			onResourceInvalidated('shoes.state', () => void this.load()),
			onTabVisible(() => void this.load()),
		];
		void this.load();
		return () => off.forEach((stop) => stop());
	}
}
