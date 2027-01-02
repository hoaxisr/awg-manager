// Страница компонента в документе панели: бандл с `mount(target, ctx)` (panel.md B25–B28, MODULES.md §6).
import { goto } from '$app/navigation';
import { apiFor } from '$lib/api/core';
import { onStream } from '$lib/api/events';
import type { Locale } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import { onResourceInvalidated, type Reasons, type ResourceKey } from '$lib/stores/storeRegistry';
import { serverNow } from '$lib/utils/serverClock';
import { coreApi, goInPanel, readableKey, type GoOptions, type Leaving } from './ctxCore';

/** `load` — файл не загрузился или сам бросил; `export` — в нём нет входа; `mount` — вход бросил. */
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

export interface NotifyOptions {
	/** Сколько показывать, мс; 0 — пока не закроют. */
	duration?: number;
	/** Технический текст под «Подробности». */
	details?: string;
	action?: { label: string; href: string } | { label: string; onClick: () => unknown };
}

/** Что получает `mount(target, ctx)`: контракт с автором, описан в MODULES.md §6. */
export interface ThirdPartyCtx {
	api: ReturnType<typeof apiFor>;
	core: typeof coreApi;
	/** Сейчас по часам роутера, мс. */
	now(): number;
	readonly locale: Locale;
	/** Название страницы в меню панели, на языке панели. */
	readonly title: string;
	/** Пока есть подписка, смена языка страницу не снимает. */
	onLocale(fn: (locale: Locale) => void): () => void;
	readonly path: string;
	onPath(fn: (path: string) => void): () => void;
	navigate(path: string): void;
	/** Полный адрес страницы вместе с `?` и `#`. */
	readonly url: URL;
	onUrl(fn: (url: URL) => void): () => void;
	/** Любой адрес панели. */
	go(href: string, options?: GoOptions): Promise<void>;
	/** Перед каждым переходом, и внутри страницы. */
	beforeGo(fn: (leaving: Leaving) => void): () => void;
	/** `reasons` — причины подсказок; `null` — измениться могло всё. */
	onInvalidated(key: string, fn: (reasons: Reasons) => void): () => void;
	onStream(key: string, fn: (data: unknown) => void): () => void;
	notify(kind: (typeof KINDS)[number], text: string, options?: NotifyOptions): void;
	/** Заменяет шапку целиком. */
	header(next: Header): void;
	/** Есть ли несохранённое: пока есть, об уходе спрашивает панель. */
	unsaved(flag: boolean): void;
	/** `true` — согласились; закрыли окно или сняли страницу — `false`. */
	confirm(question: Question): Promise<boolean>;
}

interface Deps {
	name: string;
	/** Адрес страницы компонента, от него считается `path`: `/x/<имя>`. */
	base: string;
	entry: string;
	/** Вход бандла; обычно — `mount`. */
	pick?: (bundle: Record<string, unknown>) => unknown;
	locale: Locale;
	title: () => string;
	url: URL;
	/** Страница не открылась; снимает её владелец контейнера. */
	onfail: (problem: Problem) => void;
	/** `back` — уже полный адрес. */
	onheader: (header: Header) => void;
	onunsaved: (flag: boolean) => void;
	onask: (question: Question) => Promise<boolean>;
}

export interface Mounted {
	/** Адрес сменился; чужой страницу не касается. */
	moved(url: URL): void;
	/** Переход вот-вот начнётся. */
	leaving(leaving: Leaving): void;
	/** Язык сменился; `false` — сама страница его не сменит, её надо открыть заново. */
	translated(locale: Locale): boolean;
	unmount(): void;
}

/** Часть адреса после `base`; корень — `/`. */
function pathIn(base: string, pathname: string): string | undefined {
	if (pathname === base) return '/';
	return pathname.startsWith(`${base}/`) ? pathname.slice(base.length) : undefined;
}

export function mountThirdParty(target: HTMLElement, { name, base, entry, pick = (bundle) => bundle.mount, locale, title, url, onfail, onheader, onunsaved, onask }: Deps): Mounted {
	let path = pathIn(base, url.pathname) ?? '/';
	let gone = false;
	let stop: unknown;
	const subs = new Set<() => void>();
	const paths = channel<string>();
	const urls = channel<URL>();
	const locales = channel<Locale>();
	const goings = channel<Leaving>();

	/** Подписка живёт не дольше страницы, даже если автор попросил её уже после ухода. */
	function keep(off: () => void): () => void {
		const once = () => {
			if (subs.delete(once)) off();
		};
		subs.add(once);
		if (gone) once();
		return once;
	}

	/** Подписчики одного события; отказ одного других не касается. */
	function channel<T>() {
		const fns = new Set<(value: T) => void>();
		return {
			size: () => fns.size,
			on(fn: (value: T) => void): () => void {
				// Обёртка — чтобы одна и та же `fn` дважды была двумя подписками.
				const sub = (value: T) => fn(value);
				fns.add(sub);
				return keep(() => fns.delete(sub));
			},
			tell(value: T): void {
				for (const fn of fns) {
					try {
						fn(value);
					} catch (e) {
						console.error(`${name}: subscriber failed`, e);
					}
				}
			},
		};
	}

	/** Полный адрес для пути автора; наружу — отказ. */
	function inside(to: string): string {
		const url = new URL(`${base}${to}`, location.origin);
		// Разбирает сам URL: `%2e%2e`, `\` и табуляция внутри `//` для него то же, что `..` и `/`.
		if (!to.startsWith('/') || /[?#]/.test(to) || url.pathname.includes('//') || pathIn(base, url.pathname) === undefined)
			throw new TypeError(`path "${to}" is not inside ${base}`);
		return url.pathname;
	}

	/** Кнопка — в шапке или уведомлении панели: отказ её обработчика ловить больше некому. */
	async function press(onClick: () => unknown): Promise<void> {
		try {
			await onClick();
		} catch (e) {
			console.error(`${name}: action failed`, e);
		}
	}

	const ctx: ThirdPartyCtx = {
		api: apiFor(name),
		core: coreApi,
		now: () => serverNow(),
		get locale() {
			return locale;
		},
		get title() {
			return title();
		},
		onLocale: locales.on,
		get path() {
			return path;
		},
		onPath: paths.on,
		navigate(to) {
			const href = inside(to);
			// Поздний ответ уже снятой страницы не должен вернуть на неё человека.
			if (!gone) void goto(href);
		},
		get url() {
			return url;
		},
		onUrl: urls.on,
		go: (href, options) => (gone ? Promise.resolve() : goInPanel(href, options)),
		beforeGo: goings.on,
		onInvalidated: (key, fn) => keep(onResourceInvalidated(readableKey(name, key, 'resource') as ResourceKey, fn)),
		onStream: (key, fn) => keep(onStream(readableKey(name, key, 'stream'), fn)),
		notify(kind, text, { duration, details, action } = {}) {
			if (!KINDS.includes(kind)) throw new TypeError(`notify: unknown kind "${kind}"`);
			notifications[kind](String(text), {
				...(duration !== undefined && { duration }),
				details,
				action: action && ('href' in action ? action : { label: action.label, onclick: () => void press(action.onClick) }),
			});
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
		let enter: unknown;
		try {
			enter = pick((await import(/* @vite-ignore */ entry)) as Record<string, unknown>);
		} catch (e) {
			return fail('load', e);
		}
		if (gone) return;
		if (typeof enter !== 'function') return fail('export');
		try {
			stop = await enter(target, ctx);
		} catch (e) {
			return fail('mount', e);
		}
		// Ушли, пока ждали: снимать ещё нечего было.
		if (gone) void stopAuthor();
	}
	void start();

	return {
		moved(next) {
			const inner = pathIn(base, next.pathname);
			if (inner === undefined || next.href === url.href) return;
			url = next;
			const same = inner === path;
			path = inner;
			if (!same) paths.tell(inner);
			urls.tell(next);
		},
		leaving: goings.tell,
		translated(next) {
			if (locales.size() === 0) return false;
			locale = next;
			locales.tell(next);
			return true;
		},
		unmount,
	};
}
