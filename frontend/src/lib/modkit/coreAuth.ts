// Вместо `$lib/stores/coreAuth`: вход — дело панели.
import { ApiError } from './core';
import { ctx } from './ctx';

export const coreAuth = {
	/** Вошёл ли; нет — 401 на этот запрос покажет вместо страницы форму входа. */
	async check(): Promise<boolean> {
		try {
			await ctx().core.get('/api/modules');
			return true;
		} catch (e) {
			if (e instanceof ApiError && e.status === 401) return false;
			throw e;
		}
	},
};
