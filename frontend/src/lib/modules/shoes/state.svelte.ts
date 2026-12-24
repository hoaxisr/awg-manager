// Стор экрана маршрутизации. Перечитывает по событиям модуля и ядра, по возврату на вкладку и после своих
// действий; опроса и таймеров нет. Модель — в трёх снимках: `base` — от неё правят, `remote` — последняя
// прочитанная, `draft` — правки пользователя.
import { ApiError } from '$lib/api/core';
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import {
	disable,
	enable,
	getModel,
	getNodes,
	getState,
	listTunnels,
	putModel,
	select,
	testDelay,
	type CoreTunnel,
	type Model,
	type Nodes,
	type ShoesState,
} from './api';
import { moduleDown } from './errors';
import { draftOf, sameModel, type Draft } from './model';
import { delayTargets, mode } from './view';

/** Столько проверок модуль держит разом (BEHAVIOR.md, B24). */
const MAX_TESTS = 16;

/** Чтение, у которого ответ раннего запроса не побеждает: такой вызов дожидается последнего. */
function latest<T>(ask: () => Promise<T>, done: (value: T) => void, failed: (e: unknown) => void): () => Promise<void> {
	let asked = 0;
	let last: Promise<void>;
	return () => {
		const my = ++asked;
		last = (async () => {
			let settle: () => void;
			try {
				const value = await ask();
				settle = () => done(value);
			} catch (e) {
				settle = () => failed(e);
			}
			if (my !== asked) return last;
			settle();
		})();
		return last;
	};
}

export class ShoesPage {
	state = $state.raw<ShoesState | null>(null);
	/** Отказ последнего чтения; прежний ответ остаётся. */
	stateError = $state.raw<unknown>(null);
	readonly down = $derived(moduleDown(this.stateError));
	/** `null` и когда движок не отвечает: об этом говорит состояние. */
	nodes = $state.raw<Nodes | null>(null);
	tunnels = $state.raw<CoreTunnel[] | null>(null);
	tunnelsError = $state.raw<unknown>(null);

	base = $state.raw<Model | null>(null);
	remote = $state.raw<Model | null>(null);
	draft = $state.raw<Draft | null>(null);
	modelError = $state.raw<unknown>(null);

	saving = $state(false);
	/** Отказ последнего сохранения; место в нём — строка черновика, поэтому первая же правка его снимает. */
	saveError = $state.raw<unknown>(null);
	readonly dirty = $derived(this.draft !== null && this.base !== null && !sameModel(this.draft.model, this.base));
	/** На сервере уже не то, от чего правят. */
	readonly conflict = $derived(
		this.dirty && !this.saving && this.remote !== null && this.base !== null && !sameModel(this.remote, this.base),
	);

	toggling = $state(false);
	/** `on` — включали; держится, пока состояние не станет тем, о котором просили. */
	toggleError = $state.raw<{ on: boolean; error: unknown } | null>(null);

	/** Группа, в которой меняется туннель. */
	choosing = $state<string | null>(null);
	chooseError = $state.raw<{ group: string; error: unknown } | null>(null);

	#live = false;
	/** Туннели, которые ещё предстоит проверить. */
	#queue: string[] = [];
	#testers = 0;
	/** Проверено для этого запуска движка. */
	#tested = false;

	loadState = latest(getState, (s) => this.#gotState(s), (e) => (this.stateError = e));
	loadModel = latest(getModel, (model) => this.#gotModel(model), (e) => (this.modelError = e));
	loadTunnels = latest(
		listTunnels,
		(tunnels) => {
			this.tunnels = tunnels;
			this.tunnelsError = null;
		},
		(e) => (this.tunnelsError = e),
	);
	#loadNodes = latest(getNodes, (nodes) => (this.nodes = nodes), () => (this.nodes = null));

	/** Первая загрузка и подписки; возвращает снятие. */
	start(): () => void {
		this.#live = true;
		const load = () => void Promise.all([this.loadState(), this.loadModel(), this.loadTunnels()]);
		const onvisible = () => {
			if (document.visibilityState === 'visible') load();
		};
		const off = [
			onResourceInvalidated('shoes.state', () => void this.loadState()),
			// Держатель маршрутов меняется и без события модуля.
			onResourceInvalidated('modules', () => void this.loadState()),
			onResourceInvalidated('shoes.model', () => void this.loadModel()),
			onResourceInvalidated('tunnels', () => void this.loadTunnels()),
		];
		document.addEventListener('visibilitychange', onvisible);
		load();
		return () => {
			this.#live = false;
			this.#queue = [];
			document.removeEventListener('visibilitychange', onvisible);
			for (const stop of off) stop();
		};
	}

	#gotState(s: ShoesState): void {
		// Пока модуля не было, его события сюда не доходили.
		const missed = this.down !== null || moduleDown(this.modelError) !== null;
		this.state = s;
		this.stateError = null;
		if (this.toggleError?.on ? mode(s) === 'on' : !s.right.held) this.toggleError = null;
		if (missed) void this.loadModel();
		if (s.ready) void this.#loadNodes();
		this.#testDelays();
	}

	#gotModel(model: Model): void {
		const follow = !this.dirty || (this.draft !== null && sameModel(this.draft.model, model));
		this.remote = model;
		this.modelError = null;
		if (follow) this.#accept(model);
		this.#testDelays();
	}

	#accept(model: Model): void {
		this.base = model;
		this.draft = draftOf(model);
		this.saveError = null;
	}

	/** Раз за запуск движка проверяет туннели, которых сам движок не проверяет: без этого у них нет задержки. */
	#testDelays(): void {
		if (!this.state?.ready) {
			this.#tested = false;
			this.#queue = [];
			return;
		}
		if (this.#tested || !this.base || !this.#live) return;
		this.#tested = true;
		this.#queue = delayTargets(this.base);
		for (let i = Math.min(this.#queue.length, MAX_TESTS - this.#testers); i > 0; i--) void this.#tester();
	}

	async #tester(): Promise<void> {
		this.#testers++;
		for (let tunnel = this.#queue.shift(); tunnel !== undefined; tunnel = this.#queue.shift()) {
			try {
				await testDelay({ tunnel });
			} catch {
				// Числа не будет — это и видно в строке.
			}
		}
		this.#testers--;
		if (this.#testers === 0 && this.#live) void this.#loadNodes();
	}

	/** Пока идёт сохранение, правок нет: их строки считались бы от прежней модели. */
	edit(next: Draft): void {
		if (this.saving) return;
		this.draft = next;
		this.saveError = null;
	}

	/** Отбросить правки; если на сервере уже другое — показать его. */
	cancel(): void {
		if (this.remote) this.#accept(this.remote);
	}

	takeRemote(): void {
		this.cancel();
	}

	/** `force` — поверх чужих изменений. Без него изменённое на сервере не затирается: поднимается `conflict`. */
	async save(force = false): Promise<void> {
		if (!this.draft || !this.dirty || this.saving) return;
		const sent = this.draft.model;
		this.saving = true;
		this.saveError = null;
		try {
			if (force || (await this.#unchanged())) await this.#put(sent);
		} catch (e) {
			// Правки оказались на сервере — отказ касался только ответа.
			if (this.dirty) this.saveError = e;
		}
		this.saving = false;
	}

	/** Перечитать перед записью: на сервере то, от чего правили, а не чужое и не то же самое. */
	async #unchanged(): Promise<boolean> {
		await this.loadModel();
		if (this.modelError) throw this.modelError;
		return this.dirty && sameModel(this.remote!, this.base!);
	}

	async #put(sent: Model): Promise<void> {
		try {
			await putModel(sent);
			this.remote = sent;
			this.#accept(sent);
		} finally {
			// Модуль сохраняет не дословно (обрезает названия), а отказ бывает и после записи.
			await this.loadModel();
		}
	}

	async setEnabled(on: boolean): Promise<void> {
		if (this.toggling) return;
		this.toggling = true;
		this.toggleError = null;
		try {
			await (on ? enable() : disable());
		} catch (error) {
			this.toggleError = { on, error };
		}
		await this.loadState();
		this.toggling = false;
	}

	/** Туннель группы «вручную». */
	async choose(group: string, tunnel: string): Promise<void> {
		if (this.choosing !== null) return;
		this.choosing = group;
		this.chooseError = null;
		try {
			await select(group, tunnel);
		} catch (error) {
			this.chooseError = { group, error };
			// Группа или туннель на странице устарели.
			if (error instanceof ApiError && ['not_found', 'shoes.not_selectable'].includes(error.code)) void this.loadModel();
		}
		// И после отказа: `shoes.choice_not_kept` — выбор применён, но не сохранён.
		await this.#loadNodes();
		this.choosing = null;
	}
}
