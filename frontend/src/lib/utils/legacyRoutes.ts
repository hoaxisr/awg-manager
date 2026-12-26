// Закладки списка туннелей из 2.x: список жил на `/`, теперь там «Обзор»,
// а список — на `/tunnels`. Параметры списка переносятся как есть.
const TUNNELS_LIST_PARAMS = ['tab', 'detail', 'sbDetail'];

export function legacyTunnelsHref(url: URL): string | null {
	if (url.pathname !== '/') return null;
	if (!TUNNELS_LIST_PARAMS.some((p) => url.searchParams.has(p))) return null;
	return '/tunnels' + url.search + url.hash;
}
