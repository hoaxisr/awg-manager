// Каталог компонентов и идущая операция (`GET /api/modules/catalog`): читается, только пока на него подписаны.
import { getCatalog, type CatalogView } from '$lib/api/coreModules';
import { createPollingStore } from './polling';
import { registerStore } from './storeRegistry';

export const catalog = createPollingStore<CatalogView>(getCatalog, { staleTime: 0 });
registerStore('modules', catalog);
