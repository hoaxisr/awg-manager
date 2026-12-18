import { redirect } from '@sveltejs/kit';
import type { PageLoad } from './$types';

// WARP-сканер переехал на свою страницу: старая закладка — туда, до монтирования.
export const load: PageLoad = ({ url }) => {
	if (url.searchParams.get('tab') === 'warpscout') redirect(307, '/free-vpn');
};
