// Запросы модуля policies — через общий транспорт ядра (MODULES.md §6).
import { apiFor } from '$lib/api/core';
import type { DeviceFailed, Policy, PolicyChange, State } from './types';

const api = apiFor('policies');
const path = (name: string) => `/policies/${encodeURIComponent(name)}`;

export const getState = () => api.get<State>('/state');
export const createPolicy = (description: string) => api.post<{ name: string }>('/policies', { description });
export const editPolicy = (name: string, rev: string, change: PolicyChange) => api.put<Policy>(path(name), { rev, ...change });
export const deletePolicy = (name: string, rev: string) => api.del<void>(path(name), { rev });
/** `null` — «по умолчанию». */
export const setDevices = (set: Record<string, string | null>) => api.put<{ failed: DeviceFailed[] }>('/devices', { set });
