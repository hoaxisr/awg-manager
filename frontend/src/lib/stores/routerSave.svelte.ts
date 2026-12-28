import { getRouterSave, type RouterSave } from '$lib/api/routerSave';
import { Tailed } from './tailed.svelte';

export const routerSave = new Tailed<RouterSave, RouterSave>('router.save', getRouterSave, (_, next) => next);
