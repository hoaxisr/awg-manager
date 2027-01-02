import type { ModuleRow } from '$lib/api/coreModules';

/** Бандл страниц компонента; в `npm run dev` страницы своих компонентов — исходником (vite.component.ts). */
export const entryOf = ({ name, entry }: ModuleRow): string | undefined =>
	import.meta.env.MODE === 'development' && !name.startsWith('x-') ? `/_c/src/lib/modules/${name}/entry.ts` : entry;
