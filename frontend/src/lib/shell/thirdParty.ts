// Страница стороннего компонента в документе панели (panel.md B25–B28, MODULES.md §6).
import { goto } from '$app/navigation';
import { apiFor } from '$lib/api/core';
import { onStream } from '$lib/api/events';
import type { Locale } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import { onResourceInvalidated, type ResourceKey } from '$lib/stores/storeRegistry';

/** `load` — файл не загрузился или сам бросил; `export` — в нём нет `mount`; `mount` — бросил `mount`. */
export interface Problem {
	kind: 'load' | 'export' | 'mount';
	error?: unknown;
}

const KINDS = ['success', 'error', 'info', 'warning'] as const;
const ACTION_KINDS = ['primary', 'danger'] as const;

/** Шапка страницы: рисует её панель, автор называет только содержание. */
export interface Header {
	/** Нет — название из манифеста. */
	title?: string;
	/** Ссылка «Назад» — путь внутри `/x/<имя>`. */
	back?: string;
	actions?: {
		label: string;
		onClick: () => unknown;
		/** Нет — обычная кнопка. */
		kind?: (typeof ACTION_KINDS)[number];
		disabled?: boolean;
	}[];
}

/** Вопрос окном панели. */
export interface Question {
	title: string;
	text: string;
	/** Чем кончится согласие: «Удалить», «Перезапустить». */
	confirmLabel: string;
	danger?: boolean;
}

/** Что получает `mount(target, ctx)`: контракт с автором, описан в MODULES.md §6. */
export interface ThirdPartyCtx {
	api: ReturnType<typeof apiFor>;
	locale: Locale;
	readonly path: string;
	onPath(fn: (path: string) => void): () => void;
	navigate(path: string): void;
	onInvalidated(key: string, fn: () => void): () => void;
	onStream(key: string, fn: (data: unknown) => void): () => void;
	notify(kind: (typeof KINDS)[number], text: string): void;
	/** Заменяет шапку целиком. */
	header(next: Header): void;
	/** Есть ли несохранённое: пока есть, об уходе спрашивает панель. */
	unsaved(flag: boolean): void;
	/** `true` — согласились; закрыли окно или сняли страницу — `false`. */
	confirm(question: Question): Promise<boolean>;
}

interface Deps {
	name: string;
	entry: string;
	locale: Locale;
	pathname: string;
	/** Страница не открылась; снимает её владелец контейнера. */
	onfail: (problem: Problem) => void;
	/** `back` — уже полный адрес. */
	onheader: (header: Header) => void;
	onunsaved: (flag: boolean) => void;
	onask: (question: Question) => Promise<boolean>;
}

export interface Mounted {
	/** Адрес сменился; чужой страницу не касается. */
	moved(pathname: string): void;
	unmount(): void;
}

/** Часть адреса после `/x/<имя>`; корень — `/`. */
function pathIn(name: string, pathname: string): string | undefined {
	const base = `/x/${name}`;
	if (pathname === base) return '/';
	return pathname.startsWith(`${base}/`) ? pathname.slice(base.length) : undefined;
}

export function mountThirdParty(target: HTMLElement, { name, entry, locale, pathname, onfail, onheader, onunsaved, onask }: Deps): Mounted {
	let path = pathIn(name, pathname) ?? '/';
	let gone = false;
	let stop: unknown;
	const subs = new Set<() => void>();
	const paths = new Set<(path: string) => void>();

	/** Подписка живёт не дольше страницы, даже если автор попросил её уже после ухода. */
	function keep(off: () => void): () => void {
		const once = () => {
			if (subs.delete(once)) off();
		};
		subs.add(once);
		if (gone) once();
		return once;
	}

	function own(key: string): string {
		if (!key.startsWith(`${name}.`)) throw new TypeError(`key "${key}" must start with "${name}."`);
		return key;
	}

	/** Полный адрес для пути автора; наружу — отказ. */
	function inside(to: string): string {
		const url = new URL(`/x/${name}${to}`, location.origin);
		// Разбирает сам URL: `%2e%2e`, `\` и табуляция внутри `//` для него то же, что `..` и `/`.
		if (!to.startsWith('/') || /[?#]/.test(to) || url.pathname.includes('//') || pathIn(name, url.pathname) === undefined)
			throw new TypeError(`path "${to}" is not inside /x/${name}`);
		return url.pathname;
	}

	/** Кнопка — в шапке панели: отказ её обработчика ловить больше некому. */
	async function press(onClick: () => unknown): Promise<void> {
		try {
			await onClick();
		} catch (e) {
			console.error(`${name}: header action failed`, e);
		}
	}

	const ctx: ThirdPartyCtx = {
		api: apiFor(name),
		locale,
		get path() {
			return path;
		},
		onPath(fn) {
			// Обёртка — чтобы одна и та же `fn` дважды была двумя подписками.
			const sub = (next: string) => fn(next);
			paths.add(sub);
			return keep(() => paths.delete(sub));
		},
		navigate(to) {
			const href = inside(to);
			// Поздний ответ уже снятой страницы не должен вернуть на неё человека.
			if (!gone) void goto(href);
		},
		onInvalidated: (key, fn) => keep(onResourceInvalidated(own(key) as ResourceKey, () => fn())),
		onStream: (key, fn) => keep(onStream(own(key), fn)),
		notify(kind, text) {
			if (!KINDS.includes(kind)) throw new TypeError(`notify: unknown kind "${kind}"`);
			notifications[kind](String(text));
		},
		header({ title, back, actions = [] }) {
			const next: Header = {
				title: title === undefined ? undefined : String(title),
				back: back === undefined ? undefined : inside(back),
				actions: actions.map(({ label, onClick, kind, disabled }) => {
					if (kind !== undefined && !ACTION_KINDS.includes(kind)) throw new TypeError(`header: unknown kind "${kind}"`);
					if (typeof onClick !== 'function') throw new TypeError('header: onClick must be a function');
					return { label: String(label), kind, disabled: Boolean(disabled), onClick: () => press(onClick) };
				}),
			};
			// Поздний ответ уже снятой страницы не должен попасть в шапку следующей.
			if (!gone) onheader(next);
		},
		unsaved(flag) {
			if (!gone) onunsaved(Boolean(flag));
		},
		confirm({ title, text, confirmLabel, danger }) {
			if ([title, text, confirmLabel].some((s) => typeof s !== 'string')) throw new TypeError('confirm: title, text and confirmLabel must be strings');
			if (gone) return Promise.resolve(false);
			return onask({ title, text, confirmLabel, danger: Boolean(danger) });
		},
	};

	/** Функция снятия — чужая: её отказ не должен оставить подписки и содержимое. */
	async function stopAuthor(): Promise<void> {
		try {
			if (typeof stop === 'function') await stop();
		} catch (e) {
			console.error(`${name}: page unmount failed`, e);
		}
	}

	function unmount(): void {
		if (gone) return;
		gone = true;
		void stopAuthor();
		for (const off of subs) off();
		target.replaceChildren();
	}

	function fail(kind: Problem['kind'], error?: unknown): void {
		console.error(`${name}: page did not open (${kind})`, error);
		if (!gone) onfail({ kind, error });
	}

	async function start(): Promise<void> {
		let mount: unknown;
		try {
			({ mount } = (await import(/* @vite-ignore */ entry)) as { mount?: unknown });
		} catch (e) {
			return fail('load', e);
		}
		if (gone) return;
		if (typeof mount !== 'function') return fail('export');
		try {
			stop = await mount(target, ctx);
		} catch (e) {
			return fail('mount', e);
		}
		// Ушли, пока ждали: снимать ещё нечего было.
		if (gone) void stopAuthor();
	}
	void start();

	return {
		moved(pathname) {
			const next = pathIn(name, pathname);
			if (next === undefined || next === path) return;
			path = next;
			for (const fn of paths) {
				try {
					fn(next);
				} catch (e) {
					console.error(`${name}: onPath failed`, e);
				}
			}
		},
		unmount,
	};
}
