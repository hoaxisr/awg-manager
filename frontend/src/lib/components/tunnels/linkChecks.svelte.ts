import type { TunnelListItem } from '$lib/types';
import type { Connectivity } from '$lib/utils/tunnelState';
import { linkCheckEnabled } from '$lib/utils/tunnelState';
import { checkTunnelLink } from '$lib/utils/tunnelActions';

const STAGGER_MS = 180;

/**
 * Один раз проверить связь работающих туннелей, о которых ещё ничего не
 * известно: фоновый обход приходит раз в минуту, а страницу открыли сейчас.
 * Звать при создании компонента.
 */
export function watchLinkChecks(list: () => TunnelListItem[], known: () => Map<string, Connectivity>): void {
	// Строка, а не массив: снимок туннелей новый на каждом событии трафика.
	const missing = $derived(
		list()
			.filter((t) => (t.status === 'running' || t.status === 'broken') && linkCheckEnabled(t) && !known().has(t.id))
			.map((t) => t.id)
			.join(','),
	);
	const asked = new Set<string>();
	const timers = new Set<ReturnType<typeof setTimeout>>();
	$effect(() => {
		const ids = missing ? missing.split(',') : [];
		// Итог появился или туннель остановлен — в следующий раз спросить снова.
		for (const id of asked) if (!ids.includes(id)) asked.delete(id);
		ids.filter((id) => !asked.has(id)).forEach((id, i) => {
			asked.add(id);
			const timer = setTimeout(() => {
				timers.delete(timer);
				void checkTunnelLink(id);
			}, i * STAGGER_MS);
			timers.add(timer);
		});
	});
	$effect(() => () => timers.forEach(clearTimeout));
}
