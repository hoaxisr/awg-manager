// «Сохранить» окна сервера WireGuard (решение владельца 20.12, вариант А):
// бэкенд не умеет «всё разом», поэтому изменённые группы уходят
// существующими запросами по очереди. Первая ошибка останавливает цепочку;
// уже применённое не откатывается — окно перечитывает данные и сверяет черновик.
import { m } from '$lib/i18n';
import type { api as apiClient } from '$lib/api/client';
import type { ServersSnapshot } from '$lib/stores/servers';
import type { ManagedServer, WireguardServer } from '$lib/types';
import { maskToPrefix, resolveNatMode, type NatMode } from '$lib/utils/network';

export type WgSaveGroup = 'basic' | 'nat' | 'lan' | 'policy' | 'ingress';

/** unverified — сервер создан, но роутер не подтвердил маскировку; здесь его ответ. */
export type WgSaveResult =
	| { ok: true; id: string; unverified?: unknown }
	| {
			ok: false;
			id: string | null;
			/** Исходная ошибка запроса. */
			error: unknown;
			applied: WgSaveGroup[];
			/** Что не отправлено вовсе: значение не прочитано с роутера. */
			held?: string;
			unverified?: unknown;
	  };

export interface WgServerDraft {
	description: string;
	address: string;
	/** Префикс CIDR строкой ("24"), как в поле формы. */
	mask: string;
	listenPort: number;
	mtu: number;
	endpoint: string;
	/** Только при создании. */
	generateAsc: boolean;
	awg31: boolean;
	natMode: NatMode;
	lanSegments: string[];
	policy: string;
	ingress: boolean;
}

type Api = typeof apiClient;

export interface WgSaveDeps {
	/** id сервера; null — ещё не создан. */
	id: string | null;
	supportsAwg31: boolean;
	api: Pick<
		Api,
		| 'createManagedServer'
		| 'getManagedServers'
		| 'updateManagedServer'
		| 'setManagedServerNATMode'
		| 'setManagedServerLANSegments'
		| 'setManagedServerPolicy'
	>;
	/** Снимок из ответа мутации — в стор servers. */
	apply: (s: ServersSnapshot) => void;
	/** «Обрабатывать правилами sing-box» — под замком настроек sing-box. */
	setIngress: (id: string, enabled: boolean) => Promise<void>;
	/**
	 * Текущее сохранённое (стор): нетронутые поля группы basic уходят с ним,
	 * а не со значением на момент открытия — иначе правка одного имени откатила
	 * бы порт или MTU, сменённые под открытым окном.
	 */
	live?: WgServerDraft | null;
}

export interface WgSystemSaveDeps {
	id: string;
	/** NAT/политика не прочитаны с роутера — в черновике заглушка, её не отправлять. */
	natKnown: boolean;
	policyKnown: boolean;
	api: Pick<Api, 'setWireguardServerEndpoint' | 'setWireguardServerNATEnabled' | 'setWireguardServerPolicy'>;
	apply: (s: ServersSnapshot) => void;
	setIngress: (id: string, enabled: boolean) => Promise<void>;
}

export const DEFAULT_MTU = 1376;
const GROUPS: WgSaveGroup[] = ['basic', 'nat', 'lan', 'policy', 'ingress'];

export function newServerDraft(listenPort: number, endpoint = ''): WgServerDraft {
	return {
		description: '',
		address: '10.0.0.1',
		mask: '24',
		listenPort,
		mtu: DEFAULT_MTU,
		endpoint,
		// Без маскировки это обычный WireGuard, а включить её позже — значит
		// заново выдать настройки всем клиентам.
		generateAsc: true,
		awg31: false,
		// Бэкенд создаёт сервер с NAT full (service_server.go Create).
		natMode: 'full',
		lanSegments: [],
		policy: 'none',
		ingress: false,
	};
}

export function managedDraft(s: ManagedServer, ingress: boolean): WgServerDraft {
	return {
		description: s.description ?? '',
		address: s.address,
		mask: maskToPrefix(s.mask),
		listenPort: s.listenPort,
		mtu: s.mtu || DEFAULT_MTU,
		endpoint: s.endpoint ?? '',
		generateAsc: false,
		awg31: false,
		natMode: resolveNatMode(s.natMode, s.natEnabled),
		lanSegments: s.lanSegments ?? [],
		policy: s.policy || 'none',
		ingress,
	};
}

/** NAT у системного — вкл/выкл (internet-only роутер показывает как «вкл»). */
export function systemDraft(s: WireguardServer, ingress: boolean): WgServerDraft {
	return {
		description: s.description,
		address: s.address,
		mask: maskToPrefix(s.mask),
		listenPort: s.listenPort,
		mtu: s.mtu,
		endpoint: s.endpoint ?? '',
		generateAsc: false,
		awg31: false,
		natMode: resolveNatMode(s.natMode, s.natEnabled) === 'none' ? 'none' : 'full',
		lanSegments: [],
		policy: s.policy || 'none',
		ingress,
	};
}

const sameSet = (a: string[], b: string[]) =>
	a.length === b.length && [...a].sort().join('\n') === [...b].sort().join('\n');

export function changedGroups(draft: WgServerDraft, saved: WgServerDraft): WgSaveGroup[] {
	const changed: Record<WgSaveGroup, boolean> = {
		basic:
			draft.description !== saved.description ||
			draft.address !== saved.address ||
			draft.mask !== saved.mask ||
			draft.listenPort !== saved.listenPort ||
			draft.mtu !== saved.mtu ||
			draft.endpoint.trim() !== saved.endpoint.trim(),
		nat: draft.natMode !== saved.natMode,
		lan: !sameSet(draft.lanSegments, saved.lanSegments),
		policy: draft.policy !== saved.policy,
		ingress: draft.ingress !== saved.ingress,
	};
	return GROUPS.filter((g) => changed[g]);
}

const errorCode = (e: unknown) => (e as { body?: { code?: string } }).body?.code;

/** Цепочка запросов по группам; останов на первой ошибке. */
async function runGroups(
	groups: WgSaveGroup[],
	id: string,
	applied: WgSaveGroup[],
	step: (g: WgSaveGroup) => Promise<void>,
	unverified?: unknown,
): Promise<WgSaveResult> {
	for (const g of groups) {
		try {
			await step(g);
		} catch (e) {
			return { ok: false, id, error: e, applied, ...(unverified ? { unverified } : {}) };
		}
		applied.push(g);
	}
	return { ok: true, id, ...(unverified ? { unverified } : {}) };
}

export async function saveManagedServer(
	draft: WgServerDraft,
	saved: WgServerDraft | null,
	deps: WgSaveDeps,
): Promise<WgSaveResult> {
	const { api, apply } = deps;
	const applied: WgSaveGroup[] = [];
	let id = deps.id;
	let base = saved;
	let unverified: unknown;

	if (base === null) {
		try {
			const created = await api.createManagedServer({
				address: draft.address,
				mask: draft.mask,
				listenPort: draft.listenPort,
				description: draft.description || undefined,
				endpoint: draft.endpoint.trim() || undefined,
				mtu: draft.mtu,
				generateAsc: draft.generateAsc,
				// Сервер 3.1 создаётся только со сгенерированным ASC — бэкенд иное отвергает.
				mode: draft.generateAsc && draft.awg31 && deps.supportsAwg31 ? '3.1' : undefined,
			});
			id = created.interfaceName;
		} catch (e) {
			// Сервер создан, не сверен только ASC (F594): повтор упёрся бы в
			// занятые адрес/порт — берём id из перечитанного списка и продолжаем.
			if (errorCode(e) !== 'ASC_UNVERIFIED') return { ok: false, id: null, error: e, applied };
			unverified = e;
			try {
				const list = await api.getManagedServers();
				id =
					list.find((s) => s.listenPort === draft.listenPort && s.address === draft.address)
						?.interfaceName ?? null;
			} catch {
				id = null;
			}
			// Не нашли — повтор упёрся бы в занятые адрес/порт: сказать прямо.
			if (!id) return { ok: false, id: null, error: new Error(m.servers_wg_created_not_found()), applied, unverified };
		}
		applied.push('basic');
		base = afterCreate(draft);
	}

	const serverId = id as string;
	const prev = base;
	const step = async (g: WgSaveGroup) => {
		switch (g) {
			case 'basic': {
				// Изменённое пользователем — из черновика, остальное — текущее.
				const pick = <K extends 'address' | 'mask' | 'listenPort' | 'mtu'>(k: K) =>
					draft[k] !== prev[k] ? draft[k] : (deps.live?.[k] ?? draft[k]);
				// Семантика бэкенда: нет поля — сохранить, есть — записать (пусто = очистить).
				const req: Parameters<Api['updateManagedServer']>[1] = {
					address: pick('address'),
					mask: pick('mask'),
					listenPort: pick('listenPort'),
				};
				if (draft.description !== prev.description) req.description = draft.description;
				if (draft.endpoint.trim() !== prev.endpoint.trim()) req.endpoint = draft.endpoint.trim();
				// MTU — всегда: бэкенд применяет его идемпотентно и догоняет старые серверы.
				req.mtu = pick('mtu');
				apply(await api.updateManagedServer(serverId, req));
				return;
			}
			case 'nat':
				apply(await api.setManagedServerNATMode(serverId, draft.natMode));
				return;
			case 'lan':
				apply(await api.setManagedServerLANSegments(serverId, draft.lanSegments));
				return;
			case 'policy':
				apply(await api.setManagedServerPolicy(serverId, draft.policy));
				return;
			case 'ingress':
				await deps.setIngress(serverId, draft.ingress);
		}
	};
	return runGroups(changedGroups(draft, prev), serverId, applied, step, unverified);
}

function pickBasic(d: WgServerDraft) {
	const { description, address, mask, listenPort, mtu, endpoint } = d;
	return { description, address, mask, listenPort, mtu, endpoint };
}

/** Сохранённое сразу после create: поля формы плюс то, с чем бэкенд создаёт сервер. */
export function afterCreate(draft: WgServerDraft): WgServerDraft {
	return { ...newServerDraft(draft.listenPort), ...pickBasic(draft) };
}

/** Сохранённое после частичного успеха: применённые группы взяты из черновика. */
export function withApplied(base: WgServerDraft, draft: WgServerDraft, applied: WgSaveGroup[]): WgServerDraft {
	const next = { ...base };
	for (const g of applied) {
		if (g === 'basic') Object.assign(next, pickBasic(draft));
		else if (g === 'nat') next.natMode = draft.natMode;
		else if (g === 'lan') next.lanSegments = [...draft.lanSegments];
		else if (g === 'policy') next.policy = draft.policy;
		else next.ingress = draft.ingress;
	}
	return next;
}

/** Запись интерфейса в ingressInterfaces sing-box. */
export const managedIngressRef = (iface: string) => `managed:${iface}`;
export const systemIngressRef = (iface: string) => `iface:${iface}`;

/**
 * Только по имени интерфейса ядра: `iface:<id>` (имя NDMS) бэкенд не
 * маршрутизирует и сам вычищает (healIngressRefs) — показывать его
 * «включённым» значило бы врать.
 */
export function systemIngressOn(refs: string[], s: Pick<WireguardServer, 'interfaceName'>): boolean {
	return refs.includes(systemIngressRef(s.interfaceName));
}

export async function saveSystemServer(
	draft: WgServerDraft,
	saved: WgServerDraft,
	deps: WgSystemSaveDeps,
): Promise<WgSaveResult> {
	const { api, apply, id } = deps;
	const changed = changedGroups(draft, saved).filter(
		(g) => g !== 'basic' || draft.endpoint.trim() !== saved.endpoint.trim(),
	);
	// Не прочитано с роутера — значение в черновике может быть заглушкой, не шлём.
	const blocked = (g: WgSaveGroup) => (g === 'nat' && !deps.natKnown) || (g === 'policy' && !deps.policyKnown);
	const groups = changed.filter((g) => !blocked(g));
	const unsent = changed.filter(blocked);
	const step = async (g: WgSaveGroup) => {
		if (g === 'basic') apply(await api.setWireguardServerEndpoint(id, draft.endpoint.trim()));
		else if (g === 'nat') apply(await api.setWireguardServerNATEnabled(id, draft.natMode !== 'none'));
		else if (g === 'policy') apply(await api.setWireguardServerPolicy(id, draft.policy));
		else if (g === 'ingress') await deps.setIngress(id, draft.ingress);
	};
	const applied: WgSaveGroup[] = [];
	const res = await runGroups(groups, id, applied, step);
	if (!unsent.length) return res;
	// Правку, которую не отправили, нельзя выдать за «Сохранено» — и нельзя
	// умолчать о ней, если упал и другой шаг.
	const fields = unsent.map((g) => (g === 'nat' ? m.servers_wg_nat_label() : m.servers_policy_title())).join(', ');
	const held = m.servers_wg_unsent_unread({ fields });
	return res.ok ? { ok: false, id, error: new Error(held), applied } : { ...res, held };
}
