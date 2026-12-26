import { fromStore } from 'svelte/store';
import { tunnels } from '$lib/stores/legacyTunnels';
import type { TunnelListItem } from '$lib/types';
import { linkCheckEnabled } from '$lib/utils/legacyTunnelState';
import { checkTunnelLink } from '$lib/utils/tunnelActions';

const STAGGER_MS = 180;

/**
 * Проверить связь работающих туннелей, о которых ещё ничего не известно:
 * фоновый обход приходит раз в минуту, а страницу открыли сейчас. Туннель, над
 * которым идёт операция, ждёт свежего снимка. Звать при создании компонента.
 *
 * waiting — сколько проверок ещё не запущено: страница списка пускает замеры
 * sing-box только после них.
 */
export function watchLinkChecks(list: () => TunnelListItem[]): { readonly waiting: number } {
	const known = fromStore(tunnels.connectivityMap);
	const unsettled = fromStore(tunnels.unsettled);
	// Строка, а не массив: снимок туннелей новый на каждом событии трафика.
	const missing = $derived(
		list()
			.filter((t) => (t.status === 'running' || t.status === 'broken') && linkCheckEnabled(t))
			.map((t) => t.id)
			.filter((id) => !known.current.has(id) && !unsettled.current.has(id))
			.join(','),
	);
	let waiting = $state(0);
	const asked = new Set<string>();
	const timers = new Map<string, ReturnType<typeof setTimeout>>();
	$effect(() => {
		const ids = missing ? missing.split(',') : [];
		// Итог появился, туннель остановлен или занят — в следующий раз спросить снова.
		for (const id of asked) {
			if (ids.includes(id)) continue;
			asked.delete(id);
			clearTimeout(timers.get(id));
			timers.delete(id);
		}
		ids.filter((id) => !asked.has(id)).forEach((id, i) => {
			asked.add(id);
			timers.set(
				id,
				setTimeout(() => {
					timers.delete(id);
					waiting = timers.size;
					void checkTunnelLink(id);
				}, i * STAGGER_MS),
			);
		});
		waiting = timers.size;
	});
	$effect(() => () => timers.forEach(clearTimeout));
	return {
		get waiting() {
			return waiting;
		},
	};
}
