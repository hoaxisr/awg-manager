// Данные страницы «Автосписок». Перечитываются по событиям модуля и туннелей, по возврату на вкладку и после своих действий.
import { targetKey } from '$lib/components/routing/shoesTargets';
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import { Loaded } from '$lib/utils/loaded.svelte';
import { onTabVisible } from '$lib/utils/onTabVisible';
import { getLists, getState, getWay, putSettings, putTarget, type Lists, type Mode, type State, type Way } from './api';
import { exits, exitText, wayText } from './words';

/** Черновик настроек. */
export interface Fields {
	mode: Mode;
	/** Ключ направления; пусто — не выбрано. */
	target: string;
}

export class AutolistPage {
	readonly state = new Loaded<State>(getState);
	readonly lists = new Loaded<Lists>(getLists);
	/** Живёт у Shoes: без него не читается. */
	readonly way = new Loaded<Way>(getWay);
	/** При каком Shoes и выходе читали `way`. */
	#seen = '';

	/** Как назвать выход; `null` — его нет или он ещё неизвестен. */
	readonly exit = $derived.by(() => {
		const { data } = this.state;
		return (data?.exit !== undefined ? exitText(data.exit) : null) ?? (this.way.data && wayText(this.way.data));
	});

	/** Настройки, какие они сейчас. */
	readonly fields = $derived.by((): Fields | undefined => {
		const target = this.way.data?.target;
		return this.state.data ? { mode: this.state.data.mode, target: target ? targetKey(target) : '' } : undefined;
	});

	/** Ничего ещё не настраивали; `null` — пока неизвестно. */
	readonly first = $derived.by((): boolean | null => {
		const s = this.state.data;
		if (!s) return null;
		if (s.enabled || s.added > 0 || s.hidden > 0 || s.shoes === 'ready') return false;
		if (this.way.data) return this.way.data.target === null;
		return this.way.error ? true : null;
	});

	async readState(): Promise<void> {
		await this.state.reload();
		const s = this.state.data;
		const seen = s ? JSON.stringify([s.shoes, s.exit]) : '';
		if (seen === this.#seen) return;
		this.#seen = seen;
		await this.readWay();
	}

	async readWay(): Promise<void> {
		const shoes = this.state.data?.shoes;
		if (shoes && shoes !== 'absent') await this.way.reload();
	}

	async refresh(): Promise<void> {
		await Promise.all([this.readState(), this.lists.reload()]);
	}

	/** Действие над списками и всё, что после него сменилось. */
	async act(send: () => Promise<unknown>): Promise<void> {
		await send();
		await this.refresh();
	}

	/** Выбрано ли туда же, куда правило ведёт и так. */
	async send(key: string): Promise<void> {
		const way = this.way.data;
		const choice = way && exits(way).find((c) => targetKey(c.target) === key);
		if (!choice || (way.target && targetKey(way.target) === key)) return;
		const target = await putTarget(choice.target);
		this.way.set({ ...this.way.data!, target });
	}

	async set(changes: { enabled?: boolean; mode?: Mode }): Promise<void> {
		await putSettings(changes);
		// Своё уже известно: ответ, ушедший до записи, прежнего не вернёт.
		if (this.state.data) this.state.set({ ...this.state.data, ...changes });
		await this.readState();
	}

	start(): () => void {
		const off = [
			onResourceInvalidated('autolist.state', () => void this.readState()),
			onResourceInvalidated('autolist.lists', () => void this.refresh()),
			onResourceInvalidated('tunnels', () => void this.readWay()),
			onTabVisible(() => void this.readWay()),
		];
		void this.refresh();
		return () => off.forEach((stop) => stop());
	}
}
