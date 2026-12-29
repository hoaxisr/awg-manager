// Группы и то, что нужно, чтобы назвать их цели. Всё — через прокси модуля.
import { v1 } from './api';
import type { Catalog, Group, GroupList, Hosts, Iface, ListRule, ListRulesPage, Policy, Rule, StrategyRow, Tunnel, TunnelState } from './groupTypes';

export const listGroups = (withRules = true) =>
	v1.get<{ groups: Group[] }>(withRules ? '/groups?with_rules=true' : '/groups').then((r) => r.groups);

/** Что в группе правят; живые поля (`live`, `resolver`, …) сюда не входят. */
export type GroupEdit = Partial<
	Pick<Group, 'name' | 'icon' | 'interface' | 'block' | 'devices' | 'resolve' | 'check' | 'cloudflare' | 'rules' | 'lists'>
>;

/**
 * Что `fircd` читает без умолчаний: без `name` и `interface` он стёр бы их. Остальное (правила, списки, устройства,
 * DNS, значок) отсутствующим оставляет как было.
 */
export type GroupPatch = Pick<Group, 'id' | 'name' | 'interface' | 'enable'> & GroupEdit;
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
/** Номера группе, правилам и спискам даёт `fircd`. */
export type NewGroup = Omit<GroupPatch, 'id' | 'rules' | 'lists'> & { rules?: Omit<Rule, 'id'>[]; lists?: Omit<GroupList, 'id'>[] };
/** Новая встаёт в конец. */
export const postGroup = (group: NewGroup) => v1.post<Group>(`/groups${save(true)}`, group);
export const deleteGroup = (id: string, keep = true) => v1.del<unknown>(`/groups/${id}${save(keep)}`);
/** Записать в файл то, что уже применено. */
export const saveConfig = () => v1.post<unknown>('/system/config/save');
export const listCatalog = () => v1.get<Catalog>('/groups/list/catalog');
/** Вернуть на первый туннель, не дожидаясь, пока `fircd` сделает это сам. */
export const moveUp = (id: string) => v1.post<unknown>(`/groups/${id}/move-up`);

export const getRule = (group: string, rule: string) => v1.get<Rule>(`/groups/${group}/rules/${rule}`);
export const putRule = (group: string, rule: Rule) => v1.put<unknown>(`/groups/${group}/rules/${rule.id}${save(true)}`, rule);

/** Отвечает группой: список в ней уже в очереди. */
export const syncList = (group: string, list: string) => v1.post<Group>(`/groups/${group}/lists/${list}/sync`);
export const listRules = (group: string, list: string, q: string, offset: number, limit: number) =>
	v1.get<ListRulesPage>(`/groups/${group}/lists/${list}/rules?${new URLSearchParams({ q, offset: String(offset), limit: String(limit) })}`);
export const patchListRule = (group: string, list: string, rule: Pick<ListRule, 'id'> & Partial<Pick<ListRule, 'type' | 'enable'>>) =>
	v1.patch<unknown>(`/groups/${group}/lists/${list}/rules${save(true)}`, { rules: [rule] });

export const listInterfaces = () => v1.get<{ interfaces: Iface[] }>('/system/interfaces').then((r) => r.interfaces);
export const listTunnels = () => v1.get<{ tunnels: Tunnel[] }>('/tunnels').then((r) => r.tunnels);
export const tunnelStates = () => v1.get<{ tunnels: TunnelState[] }>('/tunnels/state').then((r) => r.tunnels);

export const listHosts = () => v1.get<Hosts>('/system/hosts');
export const listPolicies = () => v1.get<{ policies: Policy[] }>('/system/policies').then((r) => r.policies);
export const listStrategies = () => v1.get<{ strategies: StrategyRow[] }>('/strategies').then((r) => r.strategies);
