// Аккаунт Cloudflare.
import { apiFor } from '$lib/api/core';

const api = apiFor('freevpn');

/** Без `force` имеющийся аккаунт модуль не меняет. */
export async function registerAccount(force = false): Promise<void> {
	await api.post('/account/register', force ? { force } : {});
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
