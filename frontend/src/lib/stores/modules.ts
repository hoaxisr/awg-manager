// Компоненты роутера (`GET /api/modules`): меню, заголовки, названия компонентов.
import { listModules, type ModuleRow } from '$lib/api/coreModules';
import { createPollingStore } from './polling';
import { registerStore } from './storeRegistry';

export const modules = createPollingStore<ModuleRow[]>(listModules, { staleTime: 0 });
registerStore('modules', modules);
