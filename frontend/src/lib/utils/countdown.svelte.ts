/** Секунды до `until` (мс часов браузера); тикает, пока жив компонент. Звать при его создании. */
export function secondsUntil(until: () => number): { readonly left: number } {
	let now = $state(Date.now());
	$effect(() => {
		// Срок сменился — отсчёт от «сейчас», а не от последнего тика; без срока не тикаем.
		const end = until();
		now = Date.now();
		if (end <= now) return;
		const timer = setInterval(() => (now = Date.now()), 1000);
		return () => clearInterval(timer);
	});
	const left = $derived(Math.max(0, Math.ceil((until() - now) / 1000)));
	return {
		get left() {
			return left;
		},
	};
}

/** «0:47». */
export const clockText = (sec: number) => `${Math.floor(sec / 60)}:${String(sec % 60).padStart(2, '0')}`;
