// Сумма ключей событий всех модулей; входит в ResourceKey (storeRegistry.ts).
// Только `import type`: код модуля оболочка не тянет (MODULES.md §6).
import type { HelloResource } from './hello/resources';

export type ModuleResourceKey = HelloResource;
