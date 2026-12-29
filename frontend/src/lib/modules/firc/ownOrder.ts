// Порядок своих способов одним списком: имена и на месте встроенных — `null`.
import type { StrategyOrder } from './desyncTypes';

export type OrderItem = string | null;

/** Не названный в порядке `fircd` считает новым и пробует первым. */
export function itemsOf(names: string[], order: StrategyOrder | undefined): OrderItem[] {
	if (!order) return [...names, null];
	const known = (list: string[]) => list.filter((name) => names.includes(name));
	const fresh = names.filter((name) => !order.above.includes(name) && !order.below.includes(name));
	return [...fresh, ...known(order.above), null, ...known(order.below)];
}

/** Порядок после сдвига строки `i` на одну. */
export function movedOrder(items: OrderItem[], i: number, by: -1 | 1): StrategyOrder {
	const next = items.with(i, items[i + by]).with(i + by, items[i]);
	const builtin = next.indexOf(null);
	return { above: next.slice(0, builtin) as string[], below: next.slice(builtin + 1) as string[] };
}
