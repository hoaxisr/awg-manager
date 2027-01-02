// Куда правило Shoes может отправить: туннели ядра, подключения роутера, прокси и группы — что выбрать и какими словами назвать.
// Нужно странице маршрутизации и «Автосписку».
import { apiFor, coreFetch } from '$lib/api/core';
import type { Tunnel } from '$lib/api/tunnels';
import type { DropdownOption } from '$lib/components/ui';
import { m } from '$lib/i18n';
import { titleOf, type Member, type Target } from './shoesRule';

/** Туннель ядра или подключение роутера (`id` — ключ участника) — поля, нужные странице. */
export type CoreTunnel = Pick<Tunnel, 'id' | 'name' | 'enabled' | 'state' | 'reason'>;

const PROXY = 'proxy:';
/** Так же подключение роутера называет и модуль: в `via`, `uplink`, узлах и состоянии. */
const IFACE = 'iface:';

/** Участник одной строкой: туннель — его id, подключение роутера — `iface:` и id, прокси — `proxy:` и id. */
export function memberKey(x: Member): string {
	if ('tunnel' in x) return x.tunnel;
	return 'iface' in x ? IFACE + x.iface : PROXY + x.proxy;
}

export function memberOf(key: string): Member {
	const [proxy, iface] = [proxyOf(key), ifaceOf(key)];
	if (proxy !== null) return { proxy };
	return iface === null ? { tunnel: key } : { iface };
}

const after = (key: string, prefix: string) => (key.startsWith(prefix) ? key.slice(prefix.length) : null);

export const proxyOf = (key: string): string | null => after(key, PROXY);
export const ifaceOf = (key: string): string | null => after(key, IFACE);

export type MemberKind = 'tunnel' | 'iface' | 'proxy';

export function kindOf(key: string): MemberKind {
	if (proxyOf(key) !== null) return 'proxy';
	return ifaceOf(key) === null ? 'tunnel' : 'iface';
}

/** Направление ещё не выбрано — пустой id или тег группы. */
export function noTarget(t: Target): boolean {
	return typeof t === 'object' && Object.values(t)[0] === '';
}

/** Ключ участника, выбранного направлением; у прочих направлений — `null`. */
export const ownMember = (t: Target): string | null => (typeof t === 'object' && !('group' in t) && !noTarget(t) ? memberKey(t) : null);

export const targetKey = (t: Target): string => {
	if (typeof t === 'string') return t;
	if (noTarget(t)) return '';
	return 'group' in t ? `group:${t.group}` : `tunnel:${memberKey(t)}`;
};

/**
 * Во что можно направить: туннели ядра и подключения роутера, пригодные или уже выбранные (B90).
 * `fresh` — список роутера читается заново: интернет-признак и описание подключения он меняет молча.
 */
export async function listTunnels(fresh = false): Promise<CoreTunnel[]> {
	const [tunnels, ifaces] = await Promise.all([
		coreFetch<CoreTunnel[]>('/api/tunnels'),
		apiFor('shoes').get<Pick<CoreTunnel, 'id' | 'name' | 'state'>[]>(fresh ? '/ifaces?fresh=true' : '/ifaces'),
	]);
	return [...tunnels, ...ifaces.map((x) => ({ ...x, id: memberKey({ iface: x.id }), enabled: true }))];
}

/** Прокси рядом с туннелями: запись с ключом участника, выключенный — `enabled: false`. `null`, пока не получен любой из
 *  двух списков: по половине не сказать, что чего-то нет. */
export function withProxies(tunnels: CoreTunnel[] | null, proxies: { id: string; title: string; enabled: boolean }[] | null): CoreTunnel[] | null {
	if (!tunnels || !proxies) return null;
	return [
		...tunnels,
		...proxies.map((p): CoreTunnel => ({ id: memberKey({ proxy: p.id }), name: p.title, enabled: p.enabled, state: 'running' })),
	];
}

export type TunnelUse = 'ok' | 'starting' | 'stopped' | 'failed' | 'deleted' | 'unknown' | 'off';

/** Из состояния движка: через что он сейчас не пройдёт. */
type Cut = { unavailableTunnels: string[] } | null;

/**
 * Почему туннель не работает, знает ядро: у модуля без связи (`unavailableTunnels`) и остановленный, и тот, что ещё
 * подключается. `external` — интерфейс поднят не ядром, но работает.
 */
export function tunnelUse(id: string, s: Cut, tunnels: CoreTunnel[] | null): TunnelUse {
	const known = tunnels?.find((t) => t.id === id);
	// О прокси известно только, есть ли он и включён ли.
	if (proxyOf(id) !== null) return !tunnels ? 'unknown' : !known ? 'deleted' : known.enabled ? 'unknown' : 'off';
	if (tunnels && !known) return 'deleted';
	const cut = s?.unavailableTunnels.includes(id);
	if (!known) return cut ? 'failed' : 'unknown';
	if (known.state === 'error') return 'failed';
	if (known.state === 'stopped' || known.state === 'starting') return known.state;
	// Уже поднялся, но движок его ещё не подхватил.
	return cut ? 'starting' : 'ok';
}

export function tunnelName(id: string, tunnels: CoreTunnel[] | null): string {
	return tunnels?.find((t) => t.id === id)?.name ?? (proxyOf(id) === null ? (ifaceOf(id) ?? id) : m.m_shoes_proxy_unnamed());
}

/** Вторая строка подключения роутера: его id, если имя — описание. */
export function ifaceNote(id: string, tunnels: CoreTunnel[] | null): string | undefined {
	const iface = ifaceOf(id);
	return iface === null || iface === tunnelName(id, tunnels) ? undefined : iface;
}

const LABELS: Partial<Record<TunnelUse, (x: { name: string }) => string>> = {
	starting: m.m_shoes_target_starting,
	stopped: m.m_shoes_target_stopped,
	failed: m.m_shoes_target_failed,
	deleted: m.m_shoes_target_deleted,
	off: m.m_shoes_target_off,
};

/** О туннеле, через который сейчас не пройти; о работающем и неизвестном говорить нечего. */
const TUNNEL_NOTES: Partial<Record<TunnelUse, () => string>> = {
	starting: m.m_shoes_tunnel_starting,
	stopped: m.m_shoes_tunnel_stopped,
	failed: m.m_shoes_tunnel_failed,
	deleted: m.m_shoes_tunnel_deleted,
};

/** То же о прокси: он бывает только выключен или удалён. */
const PROXY_NOTES: Partial<Record<TunnelUse, () => string>> = {
	off: m.m_shoes_proxy_off,
	deleted: m.m_shoes_proxy_deleted,
};

/** И о подключении роутера: включают и чинят его там же. */
const IFACE_NOTES: Partial<Record<TunnelUse, () => string>> = {
	starting: m.m_shoes_iface_starting,
	stopped: m.m_shoes_iface_stopped,
	failed: m.m_shoes_iface_failed,
	deleted: m.m_shoes_iface_deleted,
};

const NOTES: Record<MemberKind, Partial<Record<TunnelUse, () => string>>> = { tunnel: TUNNEL_NOTES, iface: IFACE_NOTES, proxy: PROXY_NOTES };

export const useNote = (use: TunnelUse, id: string) => NOTES[kindOf(id)][use]?.();

/** Туннель в выборе: имя, а у неработающего — и почему. */
export function tunnelLabel(id: string, s: Cut, tunnels: CoreTunnel[] | null): string {
	const name = tunnelName(id, tunnels);
	const use = tunnelUse(id, s, tunnels);
	if (kindOf(id) !== 'iface') return LABELS[use]?.({ name }) ?? name;
	const note = useNote(use, id);
	return note ? `${name} (${note})` : name;
}

export interface Choice {
	target: Target;
	kind: 'direct' | 'block' | 'group' | MemberKind;
	/** Тег группы или ключ участника (`memberKey`). */
	id: string;
	/** Заголовок раздела; одинаковые стоят подряд. */
	section?: string;
}

const SECTIONS: Record<MemberKind, () => string> = {
	tunnel: m.m_shoes_target_tunnels,
	iface: m.m_shoes_target_ifaces,
	proxy: m.m_shoes_target_proxies,
};

/** Участники по разделам выбора: одинаковые `section` стоят подряд, пустого раздела нет. */
export function inSections(ids: string[]): { id: string; kind: MemberKind; section: string }[] {
	return (Object.keys(SECTIONS) as MemberKind[]).flatMap((kind) =>
		ids.filter((id) => kindOf(id) === kind).map((id) => ({ id, kind, section: SECTIONS[kind]() })),
	);
}

type Groups = { tag: string; title?: string }[];

/** Группы и участники `ids` — по разделам. */
export function exitChoices(groups: Groups, ids: string[]): Choice[] {
	return [
		...groups.map((g): Choice => ({ target: { group: g.tag }, kind: 'group', id: g.tag, section: m.m_shoes_target_groups() })),
		...inSections(ids).map((x): Choice => ({ ...x, target: memberOf(x.id) })),
	];
}

export function choiceName(c: Choice, { groups }: { groups: Groups }): string | undefined {
	if (c.kind === 'direct') return m.m_shoes_target_direct();
	if (c.kind === 'block') return m.m_shoes_target_block();
	if (c.kind === 'group') return titleOf(groups.find((g) => g.tag === c.id) ?? { tag: c.id });
}

/** Направление строкой выпадающего списка. */
export function choiceOption(c: Choice, model: { groups: Groups }, s: Cut, tunnels: CoreTunnel[] | null): DropdownOption {
	return { value: targetKey(c.target), label: choiceName(c, model) ?? tunnelLabel(c.id, s, tunnels), description: ifaceNote(c.id, tunnels), group: c.section };
}
