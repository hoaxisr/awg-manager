// Компонент PhobosWG: запросы и ответы — rust/crates/awgm-mod-phobos (BEHAVIOR.md, «API и события»). Страниц
// у него нет (`ui.routes: []`): интерфейс — часть оболочки, в «Туннелях».
import { apiFor } from '$lib/api/core';
import type { Tunnel } from '$lib/api/tunnels';

export const MODULE = 'phobos';
const api = apiFor('phobos');

/** Туннель, который ведёт PhobosWG: реле на роутере и создан компонентом. */
export const isPhobos = (t: Pick<Tunnel, 'createdBy' | 'relayPort'>): boolean => t.createdBy === MODULE && t.relayPort !== undefined;

export type RowState = 'running' | 'starting' | 'stopped' | 'no_address' | 'no_engine' | 'no_params' | 'error';
export type Masking = 'AUTO' | 'STUN' | 'MEDIA' | 'NONE';

/** Незаданное — `null`. Ключа здесь нет и не бывает: только `hasKey`. */
export interface Row {
	id: string;
	name: string;
	server: string;
	endpoint: string | null;
	relayPort: number;
	hasKey: boolean;
	masking: Masking | null;
	idleTimeout: number | null;
	inTimeout: number | null;
	maxDummy: number | null;
	obfuscateBytes: number | null;
	mediaPt: number | null;
	mediaSsrc: number | null;
	mediaClock: number | null;
	state: RowState;
	reason: string | null;
	reasonCode: string | null;
}

export interface Progress {
	done: number;
	total: number;
}

export interface Engine {
	version: string;
	state: 'ready' | 'downloading' | 'missing' | 'damaged' | 'outdated';
	reason?: string;
	reasonCode?: string;
	progress?: Progress;
	/** Туннели пока на прежнем файле движка. */
	activeVersion?: string;
}

export interface State {
	engine: Engine;
	tunnels: Row[];
}

/** Числа `PUT`: `null` — не задано. */
export type ParamName = 'idleTimeout' | 'inTimeout' | 'maxDummy' | 'obfuscateBytes' | 'mediaPt' | 'mediaSsrc' | 'mediaClock';
export type Save = { server: string; relayPort: number; key?: string; masking: string | null } & Record<ParamName, number | null>;

export type ImportBody = ({ text: string } | { installLink: string; pin?: string }) & { name?: string };

export const getState = () => api.get<State>('/state');
export const importConfig = (body: ImportBody) => api.post<{ id: string; ignored: string[] }>('/import', body);
const one = (id: string) => `/tunnels/${encodeURIComponent(id)}`;
export const saveTunnel = (id: string, body: Save) => api.put<void>(one(id), body);
export const startTunnel = (id: string) => api.post<void>(`${one(id)}/start`);
export const downloadEngine = () => api.post<void>('/engine/download');
