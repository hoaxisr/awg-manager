// Подделки `$app/*` для тестов страниц: `vi.mock('$app/…', async () => (await import(…)).…)`.
import { readable } from 'svelte/store';
import { vi } from 'vitest';

export const navigation = { goto: vi.fn(), beforeNavigate: vi.fn() };

/** `$app/stores` страницы с параметром `id`. */
export const pageStores = (path: string, id: string) => ({ page: readable({ params: { id }, url: new URL(`http://localhost${path}`) }) });
