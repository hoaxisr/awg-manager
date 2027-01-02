// Вход бандла: адреса страниц компонента (MODULES.md §6).
import { feed, pages } from '$lib/modkit';

export const mount = pages({
	'/engine/shoes': () => import('./pages/Shoes.svelte'),
	'/engine/shoes/proxy': () => import('./pages/Proxies.svelte'),
	'/engine/shoes/proxy/[id]': () => import('./pages/Proxy.svelte'),
});

export const overview = feed(() => import('./OverviewProxies.svelte'));
