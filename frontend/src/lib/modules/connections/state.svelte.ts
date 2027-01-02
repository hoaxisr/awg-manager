// Состояние страницы «Соединения»: один снимок модуля и запросы к нему. Таймера нет.
import { SvelteSet } from 'svelte/reactivity';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import { notifyFailure } from '$lib/utils/failure';
import {
	closeInShoes,
	getGroups,
	getRows,
	killConnection,
	NO_FILTER,
	releaseSnapshot,
	snapshotGone,
	takeSnapshot,
	type Filter,
	type Group,
	type Row,
	type Summary,
} from './api';
import { connKey, hostPort, without } from './view';

export const PAGE = 50;
/** Больше модуль за один запрос не отдаёт. */
const CHUNK = 200;

export type View = 'list' | 'client' | 'dst';
export type Sort = 'bytes' | 'src' | 'dst';

export interface Open {
	rows: Row[];
	total: number;
}

export type Shown =
	| { view: 'list'; total: number; offset: number; rows: Row[] }
	| { view: 'client' | 'dst'; total: number; offset: number; groups: Group[]; open: Record<string, Open> };

export class Connections {
	snap = $state.raw<Summary | null>(null);
	shown = $state.raw<Shown | null>(null);
	filter = $state.raw<Filter>(NO_FILTER);
	/** Имя устройства из отбора `client`: для значка фильтра. */
	clientName = $state('');
	view = $state<View>('list');
	sort = $state<Sort>('bytes');
	desc = $state(true);
	taking = $state(false);
	error = $state.raw<unknown>(null);
	/** Соединения и группы, по которым запрос в пути. */
	busy = new SvelteSet<string>();

	#offset = 0;
	/** Раскрытые группы и сколько строк каждой нужно. */
	#open = new Map<string, number>();
	#sent = 0;
	#taking: Promise<boolean> | null = null;
	#left = false;

	/** «Обновить» и открытие страницы: новый снимок. */
	async refresh(): Promise<void> {
		if (await this.#snapshot()) await this.load();
	}

	/** Уход со страницы: снимок модулю больше не нужен. */
	leave(): void {
		this.#left = true;
		if (this.snap) release(this.snap.id);
	}

	#snapshot(): Promise<boolean> {
		return (this.#taking ??= this.#take().finally(() => (this.#taking = null)));
	}

	async #take(): Promise<boolean> {
		this.taking = true;
		try {
			const snap = await takeSnapshot();
			// Ушли раньше ответа — пришедший снимок снимаем сами.
			if (this.#left) {
				release(snap.id);
				return false;
			}
			this.snap = snap;
			this.error = null;
			return true;
		} catch (e) {
			this.error = e;
			return false;
		} finally {
			this.taking = false;
		}
	}

	/** Показанное — заново по тому же снимку; пропал он — один раз берётся новый. */
	async load(): Promise<void> {
		const my = ++this.#sent;
		for (let again = false; ; again = true) {
			const id = this.snap?.id;
			if (!id || this.#left) return;
			try {
				const shown = await this.#read(id);
				if (my !== this.#sent) return;
				this.shown = shown;
				this.error = null;
				return;
			} catch (e) {
				if (my !== this.#sent) return;
				if (!again && snapshotGone(e)) {
					// Другой запрос мог уже взять новый.
					if (this.snap?.id !== id || (await this.#snapshot())) {
						if (my !== this.#sent) return;
						continue;
					}
				} else this.error = e;
				// Строки прежнего отбора под новым были бы неправдой.
				this.shown = null;
				return;
			}
		}
	}

	async #read(id: string): Promise<Shown> {
		const view = this.view;
		const page = { ...this.filter, offset: this.#offset, limit: PAGE };
		if (view === 'list') {
			const res = await getRows(id, { ...page, sort: this.sort, dir: this.desc ? 'desc' : 'asc' });
			if (!res.rows.length && this.#back(res.total)) return this.#read(id);
			return { view, ...res, offset: this.#offset };
		}
		const res = await getGroups(id, { ...page, by: view });
		if (!res.groups.length && this.#back(res.total)) return this.#read(id);
		const open: Record<string, Open> = {};
		await Promise.all(
			res.groups.map(async ({ key }) => {
				const want = this.#open.get(key);
				if (want) open[key] = await this.#fill(id, key, want);
			}),
		);
		return { view, ...res, offset: this.#offset, open };
	}

	/** Страницы за концом не осталось (разорвали последнюю строку) — на последнюю. */
	#back(total: number): boolean {
		if (!total || this.#offset < total) return false;
		this.#offset = Math.floor((total - 1) / PAGE) * PAGE;
		return true;
	}

	#groupRows(id: string, key: string, offset: number, limit: number) {
		return getRows(id, { ...this.filter, [this.view]: key, sort: this.sort, dir: this.desc ? 'desc' : 'asc', offset, limit });
	}

	async #fill(id: string, key: string, want: number): Promise<Open> {
		const rows: Row[] = [];
		let total = 0;
		do {
			const res = await this.#groupRows(id, key, rows.length, Math.min(CHUNK, want - rows.length));
			total = res.total;
			if (!res.rows.length) break;
			rows.push(...res.rows);
		} while (rows.length < Math.min(want, total));
		return { rows, total };
	}

	toggle(key: string): void {
		const shown = this.shown;
		if (!shown || shown.view === 'list') return;
		if (shown.open[key]) {
			this.#open.delete(key);
			const open = { ...shown.open };
			delete open[key];
			this.shown = { ...shown, open };
		} else void this.more(key);
	}

	/** Следующая порция строк группы. */
	async more(key: string): Promise<void> {
		const id = this.snap?.id;
		const shown = this.shown;
		if (!id || !shown || shown.view === 'list' || this.busy.has(key)) return;
		const have = shown.open[key]?.rows ?? [];
		const my = this.#sent;
		this.#open.set(key, have.length + PAGE);
		this.busy.add(key);
		try {
			const res = await this.#groupRows(id, key, have.length, PAGE);
			const now = this.shown;
			if (my !== this.#sent || !now || now.view === 'list') return;
			this.shown = { ...now, open: { ...now.open, [key]: { total: res.total, rows: [...have, ...res.rows] } } };
		} catch (e) {
			if (my !== this.#sent) return;
			if (snapshotGone(e)) await this.load();
			else this.error = e;
		} finally {
			this.busy.delete(key);
		}
	}

	#restart(): Promise<void> {
		this.#offset = 0;
		return this.load();
	}

	setFilter(patch: Partial<Filter>): void {
		this.filter = { ...this.filter, ...patch };
		void this.#restart();
	}

	/** «Только это устройство». */
	onlyClient(r: Row): void {
		this.clientName = r.client?.name ?? r.src;
		this.setFilter({ client: r.client?.mac ?? r.src });
	}

	setView(view: View): void {
		this.view = view;
		this.shown = null;
		this.#open.clear();
		void this.#restart();
	}

	setSort(sort: Sort): void {
		this.desc = sort === this.sort ? !this.desc : sort === 'bytes';
		this.sort = sort;
		void this.#restart();
	}

	page(offset: number): void {
		this.#offset = offset;
		void this.load();
	}

	/** `true` — разорвано. */
	async kill(r: Row): Promise<boolean> {
		const key = connKey(r);
		const id = this.snap?.id;
		if (this.busy.has(key)) return false;
		this.busy.add(key);
		try {
			// Сначала в движке: весть о разрыве идёт к программе, пока роутер помнит соединение.
			if (r.shoesSrc) await closeInShoes(r);
		} catch (e) {
			this.busy.delete(key);
			notifyFailure(() => m.m_connections_kill_shoes_failed(), e);
			return false;
		}
		try {
			await killConnection(r);
		} catch (e) {
			const errno = e instanceof ApiError && e.code === 'connections.kill_failed' ? e.details?.errno : undefined;
			if (typeof errno === 'number') notifications.error(m.m_connections_kill_refused({ errno }));
			else notifyFailure((reason) => m.m_connections_kill_failed({ reason }), e);
			return false;
		} finally {
			this.busy.delete(key);
		}
		const ends = { from: r.client?.name ?? r.src, to: hostPort(r.host ?? r.dst, r.dstPort) };
		notifications.success(r.shoesSrc ? m.m_connections_killed_shoes(ends) : m.m_connections_killed(ends));
		if (this.snap && this.snap.id === id) this.snap = without(this.snap, r);
		await this.load();
		return true;
	}
}

/** Не дошло — не беда: модуль снимет снимок сам, когда панель закроют или возьмут новый. */
function release(id: string): void {
	releaseSnapshot(id).catch(() => {});
}
