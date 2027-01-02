// Вместо `$app/stores`.
import { readable } from 'svelte/store';
import { onPlace, router } from './router.svelte';

export const page = readable(router.place, (set) => {
	set(router.place);
	return onPlace(set);
});
