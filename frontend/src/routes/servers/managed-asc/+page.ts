import { redirect } from '@sveltejs/kit';
import type { PageLoad } from './$types';

// Маскировка сервера — окно на странице WireGuard; старые закладки ведут туда.
export const load: PageLoad = () => {
	redirect(307, '/servers/wireguard');
};
