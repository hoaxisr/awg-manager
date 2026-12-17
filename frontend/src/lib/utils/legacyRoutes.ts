// Закладки списка туннелей из 2.x: список жил на `/`, теперь там «Обзор»,
// а список — на `/tunnels`. Параметры списка переносятся как есть.
const TUNNELS_LIST_PARAMS = ['tab', 'detail', 'sbDetail'];

export function legacyTunnelsHref(url: URL): string | null {
	if (url.pathname !== '/') return null;
	if (!TUNNELS_LIST_PARAMS.some((p) => url.searchParams.has(p))) return null;
	return '/tunnels' + url.search + url.hash;
}

// Подписки жили вкладкой списка туннелей, теперь — своя страница. Прочие
// параметры (sbDetail — окно графика) едут с ними.
export function legacySubscriptionsHref(url: URL): string | null {
	if (url.pathname !== '/tunnels' || url.searchParams.get('tab') !== 'subscriptions') return null;
	const params = new URLSearchParams(url.search);
	params.delete('tab');
	const search = params.toString();
	return '/subscriptions' + (search ? '?' + search : '') + url.hash;
}
