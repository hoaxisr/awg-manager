// Аккаунт Cloudflare.
import { apiFor } from '$lib/api/core';

const api = apiFor('freevpn');

/** Аккаунт уже есть — модуль ничего не меняет. */
export async function registerAccount(): Promise<void> {
	await api.post('/account/register', {});
}
