// `vi.mock('$app/stores', async () => (await import('$lib/test-utils/kitStores')).pageAt(url))`
import { readable } from 'svelte/store';

/** Модуль `$app/stores` с неизменным адресом; `params` читаются при каждой новой подписке страницы. */
export const pageAt = (url: string, params?: () => Record<string, string>) => ({
	page: readable<unknown>(null, (set) => set({ url: new URL(url), params: params?.() })),
});
