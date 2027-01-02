// Вход бандла: адреса страниц компонента (MODULES.md §6).
import { pages } from '$lib/modkit';

export const mount = pages({
	'/policies': () => import('./PoliciesPage.svelte'),
	'/policies/[name]': () => import('./pages/Policy.svelte'),
});
