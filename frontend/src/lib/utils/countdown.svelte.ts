/** «Сейчас» браузера, мс: тикает раз в секунду до `until`, пока жив компонент. Звать при его создании. */
export function ticking(until: () => number): { readonly now: number } {
	let now = $state(Date.now());
	$effect(() => {
		// Срок сменился — отсчёт от «сейчас», а не от последнего тика; без срока не тикаем.
		const end = until();
		now = Date.now();
		if (end <= now) return;
		const timer = setInterval(() => (now = Date.now()), 1000);
		return () => clearInterval(timer);
	});
	return {
		get now() {
			return now;
		},
	};
}

/** Секунды до `until` (мс часов браузера). Звать при создании компонента. */
export function secondsUntil(until: () => number): { readonly left: number } {
	const clock = ticking(until);
	const left = $derived(Math.max(0, Math.ceil((until() - clock.now) / 1000)));
	return {
		get left() {
			return left;
		},
	};
}

/** «0:47». */
export const clockText = (sec: number) => `${Math.floor(sec / 60)}:${String(sec % 60).padStart(2, '0')}`;
