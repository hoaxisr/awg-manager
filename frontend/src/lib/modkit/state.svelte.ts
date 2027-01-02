// Вместо `$app/state`.
import { router } from './router.svelte';

export const page = {
	get url() {
		return router.place.url;
	},
	get params() {
		return router.place.params;
	},
	get route() {
		return router.place.route;
	},
};
