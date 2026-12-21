import { redirect } from '@sveltejs/kit';
import type { PageLoad } from './$types';

// Переехавшие вкладки — WARP-сканер и «Облако через туннель» (keendns):
// старая закладка ведёт на новое место, до монтирования.
export const load: PageLoad = ({ url }) => {
	const tab = url.searchParams.get('tab');
	if (tab === 'warpscout') redirect(307, '/free-vpn');
	if (tab === 'keendns') redirect(307, '/servers/external');
};
