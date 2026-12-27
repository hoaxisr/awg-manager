/** Переносит узел в body: панель не обрезают предки с `overflow: hidden|auto` (тело модалки). */
export function portal(node: HTMLElement, target: HTMLElement = document.body) {
	target.appendChild(node);
	return {
		destroy() {
			if (node.parentNode === target) {
				target.removeChild(node);
			}
		},
	};
}
