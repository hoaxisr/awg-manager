// Прокси и их источники (BEHAVIOR.md модуля, B73–B86). Секреты — только в телах запросов и в ответе `revealSource`:
// ни в уведомления, ни в тексты ошибок, ни в console.
import { apiFor } from '$lib/api/core';
import type { DelayResult } from '../api';

const api = apiFor('shoes');

export type Pick = 'manual' | 'fastest' | 'first';
export type Profile = 'clash' | 'v2rayN' | 'happ';

/** Одно условие «оставить»/«убрать»; условия списка складываются по «или». */
export type Condition = { country: string } | { word: string } | { server: string };

export type Note = 'fp' | 'upmbps' | 'ech' | 'congestion_control' | 'extra_headers';

/** Почему движок узел не получит. */
export type Reason =
	| 'protocol'
	| 'grpc'
	| 'httpupgrade'
	| 'http2'
	| 'transport'
	| 'http3'
	| 'header_obfs'
	| 'download_settings'
	| 'xhttp_option'
	| 'finalmask'
	| 'security'
	| 'flow'
	| 'vision_transport'
	| 'encryption'
	| 'uuid'
	| 'cipher'
	| 'ss_key'
	| 'ss_identity'
	| 'plugin'
	| 'alter_id'
	| 'obfs'
	| 'udp_relay_mode'
	| 'dialer_proxy'
	| 'wrapper'
	| 'realm'
	| 'client_certificate'
	| 'certificate_name'
	| 'naive_quic'
	| 'bad_link'
	| 'fake_range';

/** Расход и срок по ответу панели подписки: байты и секунды Unix; `null` — без предела и без срока. */
export interface Usage {
	used: number;
	total: number | null;
	expire: number | null;
}

export interface NodeShown {
	name: string;
	protocol: string | null;
	/** Только имя сервера; у негодного узла нет. */
	server: string | null;
	unsupported: Reason | null;
	notes: Note[];
}

export interface Node extends NodeShown {
	key: string;
	source: string;
	enabled: boolean;
}

export interface Subscription {
	kind: 'subscription';
	/** Только имя сервера подписки. */
	host: string | null;
	profile: Profile;
	keep: Condition[];
	drop: Condition[];
	/** 0 — только вручную. */
	refreshHours: number;
	fetchedAt: number | null;
	/** Есть свои заголовки запроса; какие — только по «Показать». */
	hasHeaders: boolean;
	/** Код отказа последней загрузки. */
	error: string | null;
	usage: Usage | null;
	skipped: number;
}

export type Source = { id: string; nodes: number } & ({ kind: 'links' } | Subscription);

export interface UsedIn {
	/** Номера правил с нуля. */
	rules: number[];
	groups: string[];
	/** «Всё остальное». */
	rest?: boolean;
}

export interface Proxy {
	id: string;
	title: string;
	icon: string | null;
	enabled: boolean;
	pick: Pick;
	uplink: string | null;
	chosen: string | null;
	sources: Source[];
	nodes: Node[];
	/** Закреплённые человеком; `nodes` уже в этом порядке. */
	nodeOrder: string[];
	usedIn: UsedIn;
}

/** Ответ на вставленные ссылки: строки без ссылки, номерами с 1. */
export type Saved = Proxy & { skipped?: number; skippedLines?: number[] };

export interface ProxyEdit {
	title?: string;
	icon?: string | null;
	enabled?: boolean;
	pick?: Pick;
	uplink?: string | null;
	/** Новое место в списке, с нуля. */
	order?: number;
	/** Закреплённые узлы целиком. */
	nodeOrder?: string[];
}

export interface Header {
	name: string;
	value: string;
}

interface Asked {
	profile?: Profile;
	headers?: Header[];
	keep?: Condition[];
	drop?: Condition[];
}

/** Что скачать: новая подписка или сохранённая (неприсланное — как в ней). */
export type PreviewRequest = (Asked & { url: string }) | (Asked & { proxy: string; source: string; url?: string });

export interface Preview {
	preview: string;
	usage: Usage | null;
	skipped: number;
	nodes: (NodeShown & { countries: string[]; state: 'in' | 'dropped' | 'not_kept' })[];
}

// `keep` и `drop` обязательны: при сохранении по предпросмотру пропуск значил бы «без условий» у нового источника
// и «прежние» у старого (B79).
export interface Conditions {
	keep: Condition[];
	drop: Condition[];
}

export type NewSource =
	| ({ kind: 'subscription'; preview: string; refreshHours?: number } & Conditions)
	| { kind: 'links'; text: string };

export type SourceEdit = ({ preview?: string; refreshHours?: number } & Conditions) | { text: string };

export type Revealed = { url: string; headers: Header[] } | { links: string[] };

const proxy = (id: string) => `/proxies/${id}`;
const source = (id: string, sid: string) => `${proxy(id)}/sources/${sid}`;

export const listProxies = () => api.get<Proxy[]>('/proxies');
export const createProxy = (body: { title: string; icon?: string }) => api.post<Proxy>('/proxies', body);
export const updateProxy = (id: string, edit: ProxyEdit) => api.put<Proxy>(proxy(id), edit);
export const removeProxy = (id: string) => api.del<void>(proxy(id));

export const postPreview = (body: PreviewRequest | ({ preview: string } & Conditions)) =>
	api.post<Preview>('/sources/preview', body);
export const addSource = (id: string, body: NewSource) => api.post<Saved>(`${proxy(id)}/sources`, body);
export const updateSource = (id: string, sid: string, edit: SourceEdit) => api.put<Saved>(source(id, sid), edit);
export const refreshSource = (id: string, sid: string) => api.post<Proxy>(`${source(id, sid)}/refresh`);
export const removeSource = (id: string, sid: string) => api.del<Proxy>(source(id, sid));
export const revealSource = (id: string, sid: string) => api.get<Revealed>(`${source(id, sid)}/reveal`);

export const setNode = (id: string, key: string, enabled: boolean) =>
	api.put<Proxy>(`${proxy(id)}/nodes/${key}`, { enabled });
export const selectNode = (id: string, node: string) => api.post<void>('/select', { proxy: id, node });
/** Без `node` — все узлы, что сейчас у движка: ответ по ключам. */
export const testProxyDelay = (id: string, node?: string) => api.post<DelayResult>('/delay', { proxy: id, node });
