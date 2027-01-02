// Вход бандла: адреса страниц компонента (MODULES.md §6).
import { feed, pages } from '$lib/modkit';

export const mount = pages({
	'/engine/firc': () => import('./pages/Firc.svelte'),
	'/engine/firc/groups/[id]': () => import('./pages/Group.svelte'),
	'/engine/firc/proxy': () => import('./pages/Proxies.svelte'),
	'/engine/firc/proxy/[id]': () => import('./pages/Proxy.svelte'),
});

export const overview = feed(() => import('./OverviewProxies.svelte'));
