// Ключи событий всех модулей; тип входит в ResourceKey (storeRegistry.ts).
// Из каталогов модулей — только их resources.ts: код модуля оболочка не тянет (MODULES.md §6).
import { AUTOLIST_RESOURCES } from './autolist/resources';
import { AWGSERVER_RESOURCES } from './awgserver/resources';
import { BACKUP_RESOURCES } from './backup/resources';
import { FIRC_RESOURCES } from './firc/resources';
import { FREEVPN_RESOURCES } from './freevpn/resources';
import { HELLO_RESOURCES } from './hello/resources';
import { PHOBOS_RESOURCES } from './phobos/resources';
import { POLICIES_RESOURCES } from './policies/resources';
import { SHOES_RESOURCES } from './shoes/resources';

/** Реестр принимает только известные ключи: незнакомый он молча пропускает. */
export const MODULE_RESOURCE_KEYS = [...HELLO_RESOURCES, ...FREEVPN_RESOURCES, ...SHOES_RESOURCES, ...FIRC_RESOURCES, ...AWGSERVER_RESOURCES, ...PHOBOS_RESOURCES, ...POLICIES_RESOURCES, ...BACKUP_RESOURCES, ...AUTOLIST_RESOURCES] as const;
export type ModuleResourceKey = (typeof MODULE_RESOURCE_KEYS)[number];
