// Группы и то, что нужно, чтобы назвать их цели. Всё — через прокси модуля.
import { v1 } from './api';
import type { Group, Iface, Tunnel, TunnelState } from './groupTypes';

export const listGroups = (withRules = true) =>
	v1.get<{ groups: Group[] }>(withRules ? '/groups?with_rules=true' : '/groups').then((r) => r.groups);

/**
 * Что `fircd` читает без умолчаний: без `name` и `interface` он стёр бы их. Остальное (правила, списки, устройства,
 * DNS, значок) отсутствующим оставляет как было.
 */
export type GroupPatch = Pick<Group, 'id' | 'name' | 'interface' | 'enable'>;
export const patchOf = ({ id, name, interface: ifaces, enable }: Group): GroupPatch => ({
	id,
	name,
	interface: ifaces,
	enable,
});

const save = (on: boolean) => (on ? '?save=true' : '');

/** Весь набор по порядку: не названная группа будет удалена. */
export const putGroups = (groups: GroupPatch[], keep = true) => v1.put<unknown>(`/groups${save(keep)}`, { groups });
export const putGroup = (id: string, patch: GroupPatch, keep = true) =>
	v1.put<unknown>(`/groups/${id}${save(keep)}`, patch);

export const listInterfaces = () => v1.get<{ interfaces: Iface[] }>('/system/interfaces').then((r) => r.interfaces);
export const listTunnels = () => v1.get<{ tunnels: Tunnel[] }>('/tunnels').then((r) => r.tunnels);
export const tunnelStates = () => v1.get<{ tunnels: TunnelState[] }>('/tunnels/state').then((r) => r.tunnels);
