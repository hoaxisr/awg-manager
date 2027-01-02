// `ctx` открытой страницы. Бандл живёт дольше неё: код верхнего уровня выполняется раньше первого `mount`
// и один раз, а `ctx` у каждого открытия свой.
import type { ThirdPartyCtx } from '$lib/shell/thirdParty';

let current: ThirdPartyCtx | undefined;

export function ctx(): ThirdPartyCtx {
	if (!current) throw new Error('component page is not open');
	return current;
}

interface Following {
	open: (ctx: ThirdPartyCtx) => () => void;
	off?: () => void;
}

const following = new Set<Following>();

/** Подписка у панели: та снимает её вместе со страницей, у следующей она открывается заново. Возвращает отписку. */
export function follow(open: Following['open']): () => void {
	const one: Following = { open, off: current && open(current) };
	following.add(one);
	return () => {
		following.delete(one);
		one.off?.();
	};
}

/** Страница открывается. */
export function adopt(next: ThirdPartyCtx): void {
	current = next;
	for (const one of following) one.off = one.open(next);
}
