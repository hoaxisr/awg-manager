// Ключи событий всех модулей; тип входит в ResourceKey (storeRegistry.ts).
// Из каталогов модулей — только их resources.ts: код модуля оболочка не тянет (MODULES.md §6).
import { FREEVPN_RESOURCES } from './freevpn/resources';
import { HELLO_RESOURCES } from './hello/resources';
import { SHOES_RESOURCES } from './shoes/resources';
import { TELEGRAM_RESOURCES } from './telegram/resources';

/** Перечитываются после обрыва потока событий ядра. */
export const MODULE_RESOURCE_KEYS = [
	...HELLO_RESOURCES,
	...FREEVPN_RESOURCES,
	...SHOES_RESOURCES,
	...TELEGRAM_RESOURCES,
] as const;
export type ModuleResourceKey = (typeof MODULE_RESOURCE_KEYS)[number];
