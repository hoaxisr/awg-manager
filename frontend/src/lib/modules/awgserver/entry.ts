// Вход бандла: адреса страниц компонента (MODULES.md §6).
import { pages } from '$lib/modkit';

export const mount = pages({
	'/servers/wireguard': () => import('./ServersPage.svelte'),
	'/servers/wireguard/[id]': () => import('./pages/Server.svelte'),
});
