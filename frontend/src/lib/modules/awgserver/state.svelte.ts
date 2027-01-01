// Стор списка и стор одного сервера: перечитывание по инвалидации (поздний ответ отбрасывается —
// `Loaded`), живые данные пиров — потоком модуля. Таймеров нет (MODULES.md §6).
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import { notifyToggleFailure } from '$lib/utils/failure';
import { Loaded } from '$lib/utils/loaded.svelte';
import { getForeign, getServer, getServers, setPeerEnabled, setServerOn, watchPeers } from './api';
import type { ForeignServer, PeerLive, PeerView, ServerRow, ServerView } from './types';

/** Переключатели: занят, пока запрос и перечитывание в пути; отказ — уведомлением. */
class Switches {
	busy = $state<Record<string, boolean>>({});

	async flip(key: string, name: string, on: boolean, send: () => Promise<unknown>, reread: () => Promise<void>): Promise<void> {
		if (this.busy[key]) return;
		this.busy[key] = true;
		try {
			await send();
			await reread();
		} catch (e) {
			notifyToggleFailure(name, on, e);
		} finally {
			this.busy[key] = false;
		}
	}
}

/** Только первое чтение страницы просит роутер заново: перечитывания по событию — без этого. */
function opening<T>(get: (fresh: boolean) => Promise<T>): () => Promise<T> {
	let fresh = true;
	return () => {
		const first = fresh;
		fresh = false;
		return get(first);
	};
}

/** Первое чтение списка и перечитывание по событию; возвращает отписку. */
function follow(read: Loaded<unknown>): () => void {
	void read.reload();
	return onResourceInvalidated('awgserver.servers', () => void read.reload());
}

export class ForeignList {
	readonly read = new Loaded<ForeignServer[]>(getForeign);
	start = () => follow(this.read);
}

export class ServerList {
	readonly read = new Loaded<ServerRow[]>(opening(getServers));
	readonly switches = new Switches();

	toggle(row: ServerRow, on: boolean): Promise<void> {
		return this.switches.flip(row.id, row.name, on, () => setServerOn(row.id, on), () => this.read.reload());
	}

	start = () => follow(this.read);
}

export class ServerStore {
	readonly read: Loaded<ServerView>;
	readonly switches = new Switches();
	/** Данные потока поверх прочитанного; каждое удачное чтение свежее их и сбрасывает. */
	#live = $derived.by((): Record<string, PeerLive> => {
		void this.read.data;
		return {};
	});

	/** Прочитанный сервер с последними данными потока. */
	server = $derived.by(() => {
		const data = this.read.data;
		return data && { ...data, peers: data.peers.map((p) => ({ ...p, ...this.#live[p.id] })) };
	});

	constructor(private readonly id: string) {
		this.read = new Loaded(opening((fresh) => getServer(id, fresh)));
	}

	toggle(on: boolean): Promise<void> {
		const name = this.server?.name ?? '';
		return this.switches.flip(this.id, name, on, () => setServerOn(this.id, on), () => this.read.reload());
	}

	togglePeer(peer: PeerView, on: boolean): Promise<void> {
		return this.switches.flip(peer.id, peer.name, on, () => setPeerEnabled(this.id, peer.id, on), () => this.read.reload());
	}

	start(): () => void {
		let close: (() => void) | undefined;
		// Поток открыт, пока вкладка видна: скрытая роутер не читает и соединение не занимает. Оборвавшийся
		// открывает заново следующее перечитывание (после обрыва связи подсказка приходит сама).
		const watch = () => {
			if (document.hidden) {
				close?.();
				close = undefined;
				return;
			}
			close ??= watchPeers(
				this.id,
				(event) => (this.#live = { ...this.#live, ...Object.fromEntries(event.peers.map((p) => [p.id, p])) }),
				() => (close = undefined),
			);
		};
		const off = onResourceInvalidated('awgserver.servers', () => {
			void this.read.reload();
			watch();
		});
		document.addEventListener('visibilitychange', watch);
		void this.read.reload();
		watch();
		return () => {
			off();
			document.removeEventListener('visibilitychange', watch);
			close?.();
		};
	}
}
