/** Указатель и геометрия для тестов перетаскивания: в jsdom раскладки нет. */
export function pointer(target: EventTarget, type: string, x: number, y: number): void {
	target.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true, pointerId: 1, isPrimary: true, button: 0, clientX: x, clientY: y }));
}

export function rect(left: number, top: number, width: number, height: number): DOMRect {
	return { left, top, width, height, right: left + width, bottom: top + height, x: left, y: top, toJSON: () => ({}) };
}

/** Клик сразу после перетаскивания гасится до следующей задачи: соседний тест его ждать не должен. */
export const clicksBack = () => new Promise<void>((done) => setTimeout(done));

/** Строки таблицы, стоящие друг под другом, и перетаскивание `from` за ручку к краю строки `to`. */
export function dragRow(rows: HTMLElement[], from: number, to: number, edge: 'before' | 'after', drop = true): void {
	const HEIGHT = 40;
	rows.forEach((row, i) => (row.getBoundingClientRect = () => rect(0, i * HEIGHT, 300, HEIGHT)));
	const y = to * HEIGHT + (edge === 'after' ? HEIGHT - 5 : 5);
	pointer(rows[from].querySelector('.awgm-dnd-handle')!, 'pointerdown', 10, from * HEIGHT + 20);
	pointer(window, 'pointermove', 10, y);
	if (drop) pointer(window, 'pointerup', 10, y);
}
