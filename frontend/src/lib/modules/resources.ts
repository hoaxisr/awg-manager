// Сумма ключей событий всех модулей; входит в ResourceKey (storeRegistry.ts).
// Из каталогов модулей — только их resources.ts: код модуля оболочка не тянет (MODULES.md §6).
import { HELLO_RESOURCES, type HelloResource } from './hello/resources';

export type ModuleResourceKey = HelloResource;

/** Перечитываются после обрыва потока событий ядра. */
export const MODULE_RESOURCE_KEYS: readonly ModuleResourceKey[] = [...HELLO_RESOURCES];
