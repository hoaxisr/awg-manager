// Аккаунт Cloudflare.
import { apiFor } from '$lib/api/core';
import type { FreeVpnState } from './state.svelte';

const api = apiFor('freevpn');

/** Без `force` имеющийся аккаунт модуль не меняет. */
export async function registerAccount(force = false): Promise<void> {
	await api.post('/account/register', force ? { force } : {});
}

/** Без аккаунта искать сервер нечем: заводим его перед запуском поиска. */
export async function ensureAccount(st: FreeVpnState): Promise<void> {
	if (st.data?.account) return;
	await registerAccount();
	await st.reload();
}

export async function importAccount(raw: string): Promise<void> {
	await api.post('/account/import', { raw });
}

/** `tunnelId` — у подключения со своим аккаунтом; без него — основной. */
export async function setLicense(license: string, tunnelId?: string): Promise<void> {
	await api.post('/account/license', { license, tunnelId });
}

export async function deleteAccount(): Promise<void> {
	await api.post('/account/delete', {});
}
