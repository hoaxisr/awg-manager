// Открытые окна (Modal, SideDrawer) — одним стеком: Esc и Tab достаются верхнему.
import { tick } from 'svelte';

const stack: symbol[] = [];

/** Последний Esc, который какое-то окно уже взяло (F426). */
let handledEscape: Event | null = null;

/** Окно открыто и лежит поверх прежних; возвращает снятие. */
export function openWindow(id: symbol): () => void {
	stack.push(id);
	return () => {
		const i = stack.indexOf(id);
		if (i !== -1) stack.splice(i, 1);
	};
}

const isTop = (id: symbol) => stack[stack.length - 1] === id;

/**
 * Esc — верхнему окну и один раз. Слушатели окон живут и пока окна закрыты, и событие приходит каждому.
 * Пометка события нужна потому, что доверенный Esc Svelte флашит прямо внутри диспатча: закрылось верхнее —
 * и нижнее уже верхнее, а событие ещё идёт (F426).
 */
export function takesEscape(id: symbol, e: KeyboardEvent): boolean {
	if (e.key !== 'Escape' || handledEscape === e || !isTop(id)) return false;
	handledEscape = e;
	return true;
}

/**
 * Держит фокус в окне: при открытии ставит его внутрь (на `[autofocus]`, иначе на само окно), Tab водит по кругу,
 * при закрытии возвращает туда, где он был, — `back`.
 */
export function holdFocus(node: HTMLElement, id: symbol, back: Element | null): { destroy(): void } {
	void tick().then(() => {
		if (node.contains(document.activeElement)) return;
		(node.querySelector<HTMLElement>('[autofocus]') ?? node).focus({ preventScroll: true });
	});
	const onkeydown = (e: KeyboardEvent) => {
		if (e.key === 'Tab' && !e.defaultPrevented && isTop(id)) keepTab(node, e);
	};
	document.addEventListener('keydown', onkeydown);
	return {
		destroy() {
			document.removeEventListener('keydown', onkeydown);
			// После всех окон, закрытых разом: верхнее ещё держит фокус. Уже уведённый не отбираем
			// и под окно, которое ещё открыто, не уводим.
			void tick().then(() => {
				if (document.activeElement !== document.body || !(back instanceof HTMLElement)) return;
				if (stack.length === 0 || back.closest('[aria-modal]')) back.focus({ preventScroll: true });
			});
		},
	};
}

function keepTab(node: HTMLElement, e: KeyboardEvent): void {
	const active = document.activeElement;
	// Уведомления лежат поверх окон: круг идёт и через них.
	const toasts = document.querySelector<HTMLElement>('.toast-container');
	const inToasts = toasts !== null && toasts.contains(active);
	const area = inToasts ? toasts : active && !node.contains(active) ? floating(node, active) : null;
	const stops = tabStops(area ?? node);
	const edge = stops[e.shiftKey ? 0 : stops.length - 1];
	const free = area !== null || node.contains(active);
	// Не с края — обычный Tab; назад с самого окна — это уже наружу.
	if (free && active !== edge && !(e.shiftKey && active === node) && stops.length > 0) return;
	e.preventDefault();
	const beyond = area === null && free && toasts ? tabStops(toasts) : [];
	const next = beyond.length > 0 ? beyond : area ? tabStops(node) : stops;
	(next[e.shiftKey ? next.length - 1 : 0] ?? node).focus();
}

/** Список или подсказка этого окна: живут в `body` после него. Остальное вне окна — то, что под ним. */
function floating(node: HTMLElement, active: Element): HTMLElement | null {
	const root = [...document.body.children].find((x) => x.contains(active));
	if (!(root instanceof HTMLElement) || root.contains(node)) return null;
	return node.compareDocumentPosition(root) & Node.DOCUMENT_POSITION_FOLLOWING ? root : null;
}

const TAB_STOPS = 'a[href], button, input:not([type="hidden"]), select, textarea, summary, iframe, [tabindex], [contenteditable]';

function tabStops(node: HTMLElement): HTMLElement[] {
	return [...node.querySelectorAll<HTMLElement>(TAB_STOPS)].filter(
		(x) =>
			x.tabIndex >= 0 &&
			!x.matches(':disabled') &&
			!x.closest('[inert]') &&
			// Нет в старых браузерах: там край — и скрытое поле, а фокус на него не встанет.
			(x.checkVisibility?.({ visibilityProperty: true }) ?? true) &&
			!skippedRadio(node, x),
	);
}

/** Из радиокнопок одной группы Tab заходит на отмеченную. */
function skippedRadio(node: HTMLElement, x: HTMLElement): boolean {
	if (!(x instanceof HTMLInputElement) || x.type !== 'radio' || x.checked) return false;
	return [...node.querySelectorAll<HTMLInputElement>('input[type="radio"]:checked')].some((r) => r.name === x.name);
}
