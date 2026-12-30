// Стор экрана маршрутизации. Перечитывает по событиям модуля и ядра, по возврату на вкладку и после своих
// действий; опроса и таймеров нет. Модель — в трёх снимках: `base` — от неё правят, `remote` — последняя
// прочитанная, `draft` — правки пользователя.
import { ApiError } from '$lib/api/core';
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import { latest } from '$lib/utils/latest';
import { onTabVisible } from '$lib/utils/onTabVisible';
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
import { freshFirst } from './freshFirst';
import { draftOf, groupTunnels, memberOf, sameModel, type Draft } from './model';
import { ProxiesStore } from './proxy/proxies.svelte';
import { withProxies } from './targets';
import { delayTargets, mode, passable, titleOf } from './view';

/** Столько проверок модуль держит разом (BEHAVIOR.md, B24). */
const MAX_TESTS = 16;

/**
 * Правки страницы, которую сняли без спроса: сессия кончилась, и на её месте вход. Только взятое в черновик:
 * недописанное в открытом правиле или окне живёт в самом компоненте и с концом сессии пропадает.
 */
let kept: { base: Model; draft: Draft } | null = null;

const connecting = (t: CoreTunnel) => t.state === 'starting';

type Check = { tunnel: string };

type Refusal = { on: boolean; error: unknown };

/** Отказы о маршрутах, занятых другим: кем и сейчас ли, говорит состояние. */
const TAKEN = ['conflict', 'shoes.firc_not_released'];

/** При таком состоянии отказ уже ни о чём: стало как просили, или маршруты у другого — о нём говорит плашка. */
function settles(s: ShoesState, { on, error }: Refusal): boolean {
	if (!on) return !s.right.held;
	if (mode(s) === 'busy') return error instanceof ApiError && TAKEN.includes(error.code);
	// Повторяют и при работающем движке: «работает» с прежней причиной — ещё не то, о чём просили.
	return mode(s) === 'on' && !s.lastError;
}

export class ShoesPage {
	state = $state.raw<ShoesState | null>(null);
	/** Отказ последнего чтения; прежний ответ остаётся. */
	stateError = $state.raw<unknown>(null);
	/** `null` и когда движок не отвечает: об этом говорит состояние. */
	nodes = $state.raw<Nodes | null>(null);
	/** Как их видит ядро; вместе с подключениями роутера. */
	#tunnels = $state.raw<CoreTunnel[] | null>(null);
	/** Проверки, которых в `nodes` ещё нет: ждут очереди, идут или закончились после последнего чтения. */
	#checks = $state.raw<Check[]>([]);
	readonly proxies = new ProxiesStore();
	/** Туннели и прокси — всё, куда можно отправить. */
	readonly tunnels = $derived(
		withProxies(passable(this.#tunnels, this.state, this.nodes, this.#checks.map((c) => c.tunnel)), this.proxies.list),
	);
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

	/** Черновик, на строки которого указывают номера правил в состоянии: при чужой модели на сервере они уже не о нём. */
	readonly noted = $derived(this.conflict ? null : this.draft);

	toggling = $state(false);
	/** `on` — включали; держится до следующего действия или пока состояние его не снимет (`settles`). */
	toggleError = $state.raw<Refusal | null>(null);

	/** Группа, в которой меняется туннель. */
	choosing = $state<string | null>(null);
	chooseError = $state.raw<{ group: string; error: unknown } | null>(null);

	#live = false;
	/** Настройки движка и выбор, при которых читали узлы; `null` — следующее состояние перечитает их. */
	#nodesFor: string | null = null;
	/** Открыто окно или правило. */
	#held = false;
	/** Проверки, которые ещё не начались. */
	#queue: Check[] = [];
	#testers = 0;
	/** Проверка началась — при настройках `#testedFor` движка. */
	#tested = new Set<string>();
	#testedFor: number | null = null;
	/** Заработали: проверка, начатая раньше, могла не пройти только поэтому. */
	#risen = new Set<string>();

	loadState = latest(getState, (s) => this.#gotState(s), (e) => (this.stateError = e));
	loadModel = latest(getModel, (model) => this.#gotModel(model), (e) => (this.modelError = e));
	loadTunnels = freshFirst(latest(
		listTunnels,
		(tunnels) => {
			// Первый список — ещё не перемена.
			const before = this.#tunnels ?? tunnels;
			for (const t of tunnels) {
				if (before.find(({ id }) => id === t.id)?.state === t.state) continue;
				// Снова подключается — прежняя проверка об этом не знала.
				if (connecting(t)) this.#tested.delete(t.id);
				if (t.state === 'running') this.#risen.add(t.id);
				else this.#risen.delete(t.id);
			}
			this.#tunnels = tunnels;
			this.tunnelsError = null;
			this.#testDelays();
		},
		(e) => (this.tunnelsError = e),
	));
	#loadNodes = latest(
		getNodes,
		(nodes) => {
			this.nodes = nodes;
			this.#testDelays();
		},
		() => {
			this.nodes = null;
			this.#nodesFor = null;
		},
	);

	/** Первая загрузка и подписки; возвращает снятие. */
	start(): () => void {
		this.#live = true;
		if (kept) ({ base: this.base, draft: this.draft } = kept);
		kept = null;
		const load = (fresh = false) => {
			this.#nodesFor = null;
			void Promise.all([this.loadState(), this.loadModel(), this.loadTunnels(fresh)]);
		};
		const off = [
			onResourceInvalidated('shoes.state', () => void this.loadState()),
			// Держатель маршрутов меняется и без события модуля.
			onResourceInvalidated('modules', () => void this.loadState()),
			onResourceInvalidated('shoes.model', () => void this.loadModel()),
			onResourceInvalidated('tunnels', () => void this.loadTunnels()),
			onResourceInvalidated('shoes.ifaces', () => void this.loadTunnels()),
			onTabVisible(() => load(true)),
			this.proxies.start(),
		];
		// Страницу открыл человек; вернулся на вкладку — мог сменить подключение в настройках роутера.
		load(true);
		return () => {
			this.#live = false;
			this.#queue = [];
			// После осознанного ухода черновик уже чист.
			kept = this.dirty ? { base: this.base!, draft: this.draft! } : null;
			for (const stop of off) stop();
		};
	}

	/** Убранный из черновика список движок ещё держит: название — из сохранённой модели. */
	listTitle(tag: string): string {
		return titleOf([this.draft?.model, this.base].flatMap((x) => x?.ruleSets ?? []).find((x) => x.tag === tag) ?? { tag });
	}

	#gotState(s: ShoesState): void {
		// Пока модуля не было, его события сюда не доходили.
		const missed = moduleDown(this.stateError) !== null || moduleDown(this.modelError) !== null;
		// Задержки и «сейчас» — от прежних настроек движка.
		if (s.applied !== this.state?.applied) this.nodes = null;
		this.state = s;
		this.stateError = null;
		if (this.toggleError && settles(s, this.toggleError)) this.toggleError = null;
		if (missed) void this.loadModel();
		// Состояние меняется и на каждой пачке записанных маршрутов: узлам до неё дела нет.
		const nodesFor = s.ready ? JSON.stringify([s.applied, s.choices]) : null;
		if (nodesFor !== this.#nodesFor) {
			this.#nodesFor = nodesFor;
			if (nodesFor) void this.#loadNodes();
		}
		this.#testDelays();
	}

	#gotModel(model: Model): void {
		// Правило бывает открыто раньше первой модели: по адресу `?rule=new`.
		const follow = this.draft === null || (!this.dirty && !this.#held) || sameModel(this.draft.model, model);
		this.remote = model;
		this.modelError = null;
		// Отказ был о прежней группе.
		this.chooseError = null;
		if (follow) this.#accept(model);
		this.#testDelays();
	}

	#accept(model: Model): void {
		// Та же модель — прежние объекты: по ним живут строки, с фокусом и раскрытым.
		if (!this.base || !sameModel(model, this.base)) this.base = model;
		this.draft = draftOf(this.base);
		this.saveError = null;
	}

	/**
	 * Проверяет туннели, которых сам движок не проверяет: без этого у них нет задержки. Раз на каждые настройки
	 * движка и только те, чью задержку он ещё не знает, — иначе проверял бы каждый заход на страницу. Задержка туннеля,
	 * который для ядра подключается, могла устареть: она держится до следующей проверки. Такой проверяется и в группе:
	 * движок проверит его сам, но узлы страница перечитывает только после своей проверки. Заработал, а задержки нет —
	 * проверяется ещё раз.
	 */
	#testDelays(): void {
		if (!this.state?.ready) {
			this.#testedFor = null;
			this.#queue = [];
			return;
		}
		if (!this.base || !this.nodes || !this.#live) return;
		if (this.#testedFor !== this.state.applied) {
			this.#testedFor = this.state.applied;
			this.#tested.clear();
			this.#risen.clear();
			this.#queue = [];
		}
		const { base, nodes } = this;
		const known = (id: string) => nodes.tunnels.some((t) => t.id === id && t.delayMs !== null);
		const doubted = (id: string) => this.#tunnels?.some((t) => t.id === id && connecting(t));
		// Пока проверка идёт, о задержке судить рано.
		const again = [...this.#risen].filter((id) => !this.#checks.some((c) => c.tunnel === id));
		for (const id of again) {
			this.#risen.delete(id);
			this.#tested.delete(id);
		}
		const members = base.groups.flatMap(groupTunnels).filter((id) => doubted(id) || again.includes(id));
		const checks: Check[] = [];
		for (const tunnel of [...delayTargets(base), ...members]) {
			if (this.#tested.has(tunnel) || (known(tunnel) && !doubted(tunnel))) continue;
			this.#tested.add(tunnel);
			checks.push({ tunnel });
		}
		if (checks.length === 0) return;
		this.#queue.push(...checks);
		this.#checks = [...this.#checks, ...checks];
		for (let i = Math.min(this.#queue.length, MAX_TESTS - this.#testers); i > 0; i--) void this.#tester();
	}

	async #tester(): Promise<void> {
		this.#testers++;
		for (let check = this.#queue.shift(); check; check = this.#queue.shift()) {
			try {
				await testDelay(memberOf(check.tunnel));
			} catch {
				// Числа не будет — это и видно в строке.
			}
		}
		this.#testers--;
		if (this.#testers > 0 || !this.#live) return;
		const done = this.#checks;
		await this.#loadNodes();
		// За время чтения могли начаться новые, и того же туннеля.
		this.#checks = this.#checks.filter((c) => !done.includes(c));
		this.#testDelays();
	}

	/** Пока идёт сохранение, правок нет: их строки считались бы от прежней модели. */
	edit(next: Draft): void {
		if (this.saving) return;
		this.draft = next;
		this.saveError = null;
		// Своих правок не осталось — и на экране то, что на сервере, даже если это уже чужое.
		if (!this.dirty && !this.#held) this.cancel();
	}

	/**
	 * Открыто окно или правило: недописанное в нём — уже правка, и чужая модель под ним не подменяется —
	 * о ней скажут после «Готово».
	 */
	hold(on: boolean): void {
		// Правило или окно открыл человек: в нём выбирают направление.
		if (on && !this.#held) void this.loadTunnels(true);
		this.#held = on;
		if (!on && !this.dirty) this.cancel();
	}

	/** Отбросить правки; если на сервере уже другое — показать его. */
	cancel(): void {
		const model = this.remote ?? this.base;
		if (model) this.#accept(model);
	}

	/** `force` — поверх чужих изменений. Без него изменённое на сервере не затирается: поднимается `conflict`. */
	async save(force = false): Promise<void> {
		if (!this.draft || !this.dirty || this.saving) return;
		const sent = this.draft.model;
		this.saving = true;
		this.saveError = null;
		this.toggleError = null;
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
		let refusal: Refusal | null = null;
		try {
			await (on ? enable() : disable());
			this.chooseError = null;
		} catch (error) {
			refusal = { on, error };
		}
		await this.loadState();
		// После состояния: иначе отказ, о котором говорит оно само, успел бы мелькнуть.
		if (refusal && !(this.state && settles(this.state, refusal))) this.toggleError = refusal;
		this.toggling = false;
	}

	/** Участник группы «вручную» (`memberKey`). */
	async choose(group: string, member: string): Promise<void> {
		if (this.choosing !== null) return;
		this.choosing = group;
		this.chooseError = null;
		try {
			await select(group, memberOf(member));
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
