/** Сколько низа страницы закрыто и насколько сдвинуто окно, пикселей. */
export interface Keyboard {
	covered: number;
	top: number;
}

/** Экранная клавиатура окно не уменьшает, а перекрывает снизу и сдвигает. `page` — родитель страницы. */
export function watchKeyboard(page: Element, onchange: (keyboard: Keyboard) => void): () => void {
	const view = window.visualViewport;
	if (!view) return () => {};
	const measure = () => {
		// При увеличении щипком высота меньше во столько же раз, а сдвиг — это прокрутка пользователя.
		const { bottom } = page.getBoundingClientRect();
		onchange({ covered: Math.max(0, bottom - view.height * view.scale), top: view.scale === 1 ? view.offsetTop : 0 });
	};
	view.addEventListener('resize', measure);
	view.addEventListener('scroll', measure);
	return () => {
		view.removeEventListener('resize', measure);
		view.removeEventListener('scroll', measure);
	};
}
