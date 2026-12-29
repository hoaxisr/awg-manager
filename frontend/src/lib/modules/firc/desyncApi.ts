// Ручки обхода без сервера и способов обхода через прокси модуля.
import { v1 } from './api';
import type { CheckRes, FindsRes, MemoryRes, ParseRes, SearchSet, Strategy, StrategyOrder, StrategyFile, StrategyProto } from './desyncTypes';

/** С `all` — все строки (до 1024, без порядка): отвечает только работающий туннель. */
export const readMemory = (id: string, all: boolean) => v1.get<MemoryRes>(`/tunnels/${id}/desync${all ? '?all=1' : ''}`);
export const forgetRow = (id: string, key: string, proto: StrategyProto) => v1.post<unknown>(`/tunnels/${id}/desync/forget`, { key, proto });
export const clearMemory = (id: string) => v1.post<unknown>(`/tunnels/${id}/desync/clear`);

/** `order` нет — порядок подбирается сам. */
export const readStrategies = () => v1.get<{ strategies: Strategy[]; order?: StrategyOrder }>('/strategies');
export const putOrder = (order: StrategyOrder) => v1.put<unknown>('/strategies/order', order);
export const addStrategies = (strategies: { name: string; text: string }[]) => v1.post<unknown>('/strategies', { strategies });
export const deleteStrategy = (name: string) => v1.del<unknown>(`/strategies/${encodeURIComponent(name)}`);
export const parsePaste = (text: string) => v1.post<ParseRes>('/strategies/parse', { text });

export const readFiles = () => v1.get<{ files: StrategyFile[] }>('/strategy-files').then((r) => r.files);
export const putFile = (name: string, data: string) => v1.put<unknown>(`/strategy-files/${encodeURIComponent(name)}`, { data });
export const deleteFile = (name: string) => v1.del<unknown>(`/strategy-files/${encodeURIComponent(name)}`);

/** Без `tunnel` — через первый включённый обход или обычный путь роутера. */
export type CheckReq = { tunnel?: string; sites: string[] } & ({ text: string; pick: number[] } | { find: SearchSet });
export const readCheck = () => v1.get<CheckRes>('/strategy-check');
export const startCheck = (req: CheckReq) => v1.post<{ id: number }>('/strategy-check', req);
export const stopCheck = (id: number) => v1.del<unknown>(`/strategy-check?id=${id}`);
export const readFinds = () => v1.get<FindsRes>('/strategy-finds');
