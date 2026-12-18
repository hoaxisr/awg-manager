import { redirect } from '@sveltejs/kit';
import type { PageLoad } from './$types';
import { legacySubscriptionsHref } from '$lib/utils/legacyRoutes';

// Закладка вкладки подписок — на их страницу, до монтирования списка.
export const load: PageLoad = ({ url }) => {
	// url.hash в load недоступен (SvelteKit бросает) — копия без него.
	const href = legacySubscriptionsHref(new URL(url.pathname + url.search, url.origin));
	if (href) redirect(307, href);
};
