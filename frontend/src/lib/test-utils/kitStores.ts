// `vi.mock('$app/stores', async () => (await import('$lib/test-utils/kitStores')).pageAt(url))`
import { readable } from 'svelte/store';

/** Модуль `$app/stores` с неизменным адресом. */
export const pageAt = (url: string) => ({ page: readable({ url: new URL(url) }) });
