// Вход бандла: адреса страниц компонента (MODULES.md §6).
import { pages } from '$lib/modkit';

export const mount = pages({ '/connections': () => import('./pages/Connections.svelte') });
