// Компоненты роутера (`GET /api/modules`): меню, заголовки, названия компонентов.
import { listModules, type ModuleRow } from '$lib/api/coreModules';
import { createPollingStore } from './polling';
import { registerStore } from './storeRegistry';

export const modules = createPollingStore<ModuleRow[]>(listModules, { staleTime: 0 });
registerStore('modules', modules);

/** Заголовок компонента на языке панели; в списке его ещё нет — имя. */
export const moduleTitle = (list: ModuleRow[] | null | undefined, name: string, lang: keyof ModuleRow['title']) =>
	list?.find((r) => r.name === name)?.title[lang] ?? name;
