// Часы роутера. Штампы рукопожатия и запуска ставит он, а часы браузера с ним
// могут расходиться на минуты — свежесть штампа по ним не определить.
let skewMs = 0;

/** Заголовок Date ответа панели: точность секунда, поэтому мелкая разница — не сдвиг. */
export function noteServerDate(header: string | null): void {
	const at = Date.parse(header ?? '');
	if (Number.isNaN(at)) return;
	const skew = at - Date.now();
	if (Math.abs(skew - skewMs) > 2_000) skewMs = Math.abs(skew) > 2_000 ? skew : 0;
}

/** Сейчас по часам роутера; до первого ответа — по часам браузера. `now` — «сейчас» браузера, если оно тикает. */
export function serverNow(now = Date.now()): number {
	return now + skewMs;
}
