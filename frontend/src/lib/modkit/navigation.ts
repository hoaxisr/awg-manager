// Вместо `$app/navigation`: переходит панель, а спрашивает об уходе страница.
import { onMount } from 'svelte';
import type { GoOptions } from '../shell/ctxCore';
import { ctx, follow } from './ctx';
import { locate, onPlace, router, type Place } from './router.svelte';

export const goto = (href: string | URL, options?: GoOptions): Promise<void> => ctx().go(String(href), options);

export interface BeforeNavigate {
	type: 'leave' | 'popstate' | 'goto';
	from: Place;
	to: Place | null;
	delta?: number;
	willUnload: boolean;
	cancel(): void;
}

export function beforeNavigate(fn: (navigation: BeforeNavigate) => void): void {
	onMount(() =>
		follow((ctx) =>
			ctx.beforeGo(({ to, delta, unload, cancel }) =>
				fn({
					type: to === null ? 'leave' : delta === undefined ? 'goto' : 'popstate',
					from: router.place,
					to: to && locate(to),
					delta,
					willUnload: unload,
					cancel,
				}),
			),
		),
	);
}

export function afterNavigate(fn: () => void): void {
	onMount(() => {
		fn();
		return onPlace(fn);
	});
}
