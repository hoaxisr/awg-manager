// Автоматическая смена сервера у туннеля WARP, добавленного не этой страницей (B92 модуля).
import { apiFor } from '$lib/api/core';
import type { AutoswapRow } from './api';

const api = apiFor('freevpn');

/** `keyError` — туннель принят, но искать новый сервер нечем; повтор `adopt` пробует снова. */
export type Adopted = AutoswapRow & { keyError?: { code: string; message: string } };

export const adopt = (tunnelId: string): Promise<Adopted> => api.post('/adopt', { tunnelId, enabled: true });

/** Туннель возвращается в список других; сервер остаётся нынешний. */
export async function release(tunnelId: string): Promise<void> {
	await api.post('/adopt', { tunnelId, enabled: false });
}
