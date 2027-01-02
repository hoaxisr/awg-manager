// Вход бандла компонента выпуска (MODULES.md §6): `entry.ts` называет страницы, остальное — здесь.
import { mount, unmount, type Component } from 'svelte';
import { adoptLocale } from '$lib/i18n/locale.svelte';
import type { ThirdPartyCtx } from '$lib/shell/thirdParty';
import { serviceLetterIcons } from '$lib/stores/serviceLetterIcons';
import { adopt } from './ctx';
import Root from './Root.svelte';
import { router, useRoutes, type Routes } from './router.svelte';

/** Стили бандла лежат рядом с ним одним файлом; в dev их вставляет Vite. */
let styles: Promise<void> | undefined;

function loadStyles(): Promise<void> {
	if (!import.meta.env.PROD) return Promise.resolve();
	const at = import.meta.url;
	return (styles ??= new Promise((done, fail) => {
		const link = document.createElement('link');
		link.rel = 'stylesheet';
		link.href = String(new URL('./index.css', at));
		link.onload = () => done();
		link.onerror = () => fail(new Error(`${link.href} did not load`));
		document.head.append(link);
	}));
}

/** Перечитать то, что могло смениться, пока страницы компонента не было: бандл между открытиями живёт. */
function open(ctx: ThirdPartyCtx): Promise<void> {
	adopt(ctx);
	adoptLocale(ctx.locale);
	ctx.onLocale(adoptLocale);
	serviceLetterIcons.init();
	return loadStyles();
}

/** `mount` бандла: страницы компонента по адресам. */
export function pages(routes: Routes) {
	return async (target: HTMLElement, ctx: ThirdPartyCtx): Promise<() => void> => {
		useRoutes(routes);
		await open(ctx);
		await router.open(ctx.url);
		ctx.onUrl((url) => void router.open(url));
		const app = mount(Root, { target });
		return () => void unmount(app);
	};
}

/** `overview` бандла: прокси движка для «Обзора». */
export function feed<T>(load: () => Promise<{ default: Component<{ report: (view: T) => void }> }>) {
	return async (target: HTMLElement, ctx: ThirdPartyCtx, report: (view: T) => void): Promise<() => void> => {
		await open(ctx);
		const { default: Feed } = await load();
		const app = mount(Feed, { target, props: { report } });
		return () => void unmount(app);
	};
}
