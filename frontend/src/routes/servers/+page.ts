import { redirect } from '@sveltejs/kit';
import type { PageLoad } from './$types';

// «Серверы» — четыре страницы; голый адрес и старые закладки ведут на WireGuard.
export const load: PageLoad = () => {
	redirect(307, '/servers/wireguard');
};
