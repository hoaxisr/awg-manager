// Стор списка и стор одного сервера: перечитывание по инвалидации (поздний ответ отбрасывается —
// `Loaded`), живые данные пиров — потоком ядра. Таймеров нет (MODULES.md §6).
import { onStream } from '$lib/api/events';
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import { notifyToggleFailure } from '$lib/utils/failure';
import { Loaded } from '$lib/utils/loaded.svelte';
import { getServer, getServers, setPeerEnabled, setServerOn } from './api';
import type { PeerLive, PeersEvent, PeerView, ServerRow, ServerView } from './types';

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

export class ServerList {
	readonly read = new Loaded<ServerRow[]>(opening(getServers));
	readonly switches = new Switches();

	toggle(row: ServerRow, on: boolean): Promise<void> {
		return this.switches.flip(row.id, row.name, on, () => setServerOn(row.id, on), () => this.read.reload());
	}

	/** Первая загрузка и подписка; возвращает отписку. */
	start(): () => void {
		void this.read.reload();
		return onResourceInvalidated('awgserver.servers', () => void this.read.reload());
	}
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
		const offs = [
			onResourceInvalidated('awgserver.servers', () => void this.read.reload()),
			// Поток общий на вкладку: чужие серверы пропускаются.
			onStream('awgserver.peers', (data) => {
				const event = data as PeersEvent;
				if (event.server !== this.id) return;
				this.#live = { ...this.#live, ...Object.fromEntries(event.peers.map((p) => [p.id, p])) };
			}),
		];
		void this.read.reload();
		return () => offs.forEach((off) => off());
	}
}
