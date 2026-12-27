/**
 * Поведение списка Dropdown: открытие, клавиши, подсвеченный пункт и место
 * панели на экране. Разметка — в Dropdown.svelte и DropdownPanel.svelte.
 * Создавать при инициализации компонента: внутри эффекты.
 */
import { tick } from 'svelte';
import type { DropdownOption } from './Dropdown.svelte';

const VIEWPORT_PADDING = 8;
const PANEL_GAP = 4;
const PLAIN_PANEL_WIDTH = 220;
const ESTIMATED_PANEL_HEIGHT = 280; // matches max-height in CSS

interface Source<T extends string> {
	options: () => DropdownOption<T>[];
	value: () => T;
	disabled: () => boolean;
	plain: () => boolean;
	select: (v: T) => void;
}

export class Listbox<T extends string> {
	open = $state(false);
	triggerEl = $state<HTMLButtonElement | null>(null);
	panelEl = $state<HTMLDivElement | null>(null);
	activeIndex = $state(-1);
	menuUp = $state(false);

	// Computed coords for fixed-position portaled panel.
	top = $state(0);
	left = $state(0);
	width = $state(0);

	constructor(private src: Source<T>) {
		$effect(() => {
			if (!this.open) return;
			window.addEventListener('keydown', this.#escCapture, true);
			return () => window.removeEventListener('keydown', this.#escCapture, true);
		});

		$effect(() => {
			if (this.open) {
				document.addEventListener('mousedown', this.#clickOutside);
				return () => document.removeEventListener('mousedown', this.#clickOutside);
			}
		});

		$effect(() => {
			if (!this.open || !this.panelEl) return;
			// Initial placement on the next frame so the panel has been laid out.
			const raf = requestAnimationFrame(this.#recompute);
			// Recompute when the menu's own size changes (async content load, group expansion).
			const ro = new ResizeObserver(() => this.#recompute());
			ro.observe(this.panelEl);
			// Recompute on any ancestor scroll (capture phase catches scroll events
			// from any scroll container, including modal body) and on window resize.
			const onWindowChange = () => this.#recompute();
			window.addEventListener('resize', onWindowChange);
			window.addEventListener('scroll', onWindowChange, true);
			return () => {
				cancelAnimationFrame(raf);
				ro.disconnect();
				window.removeEventListener('resize', onWindowChange);
				window.removeEventListener('scroll', onWindowChange, true);
			};
		});
	}

	/** В строке таблицы надпись узкая: список шире её, но не за краем окна. */
	#placeAcross(rect: DOMRect) {
		const plain = this.src.plain();
		this.width = plain ? Math.max(rect.width, PLAIN_PANEL_WIDTH) : rect.width;
		this.left = plain ? Math.max(VIEWPORT_PADDING, Math.min(rect.left, window.innerWidth - VIEWPORT_PADDING - this.width)) : rect.left;
	}

	#recompute = () => {
		if (!this.triggerEl) return;
		const rect = this.triggerEl.getBoundingClientRect();
		this.#placeAcross(rect);

		// Use measured panel height if available, otherwise estimate.
		const measuredH = this.panelEl?.getBoundingClientRect().height ?? 0;
		const panelHeight = measuredH > 0 ? measuredH : ESTIMATED_PANEL_HEIGHT;

		const spaceBelow = window.innerHeight - rect.bottom - VIEWPORT_PADDING;
		const spaceAbove = rect.top - VIEWPORT_PADDING;

		// Flip up only if there isn't enough room below AND there's more room above.
		const flip = panelHeight > spaceBelow && spaceAbove > spaceBelow;
		this.menuUp = flip;

		if (flip) {
			this.top = Math.max(VIEWPORT_PADDING, rect.top - panelHeight - PANEL_GAP);
		} else {
			this.top = rect.bottom + PANEL_GAP;
		}
	};

	#openPanel() {
		if (this.src.disabled()) return;
		this.open = true;
		this.menuUp = false;
		// Capture initial coords from trigger BEFORE panel is mounted, so
		// the portal renders at a sensible position from frame one.
		if (this.triggerEl) {
			const rect = this.triggerEl.getBoundingClientRect();
			this.#placeAcross(rect);
			this.top = rect.bottom + PANEL_GAP;
		}
		// Focus the currently selected option, or the first enabled one.
		const value = this.src.value();
		const selectedIdx = this.src.options().findIndex((o) => o.value === value);
		this.activeIndex = selectedIdx >= 0 ? selectedIdx : this.#firstEnabled();
	}

	#close() {
		this.open = false;
		this.activeIndex = -1;
		this.menuUp = false;
	}

	toggle = () => {
		if (this.open) this.#close();
		else this.#openPanel();
	};

	#firstEnabled(): number {
		return this.src.options().findIndex((o) => !o.disabled);
	}

	#nextEnabled(from: number, dir: 1 | -1): number {
		const options = this.src.options();
		if (options.length === 0) return -1;
		let i = from;
		for (let n = 0; n < options.length; n++) {
			i = (i + dir + options.length) % options.length;
			if (!options[i].disabled) return i;
		}
		return from;
	}

	selectIndex(idx: number) {
		const opt = this.src.options()[idx];
		if (!opt || opt.disabled) return;
		if (this.src.value() !== opt.value) this.src.select(opt.value);
		this.#close();
		this.triggerEl?.focus();
	}

	triggerKey = async (e: KeyboardEvent) => {
		if (e.key === 'ArrowDown' || e.key === 'ArrowUp' || e.key === 'Enter' || e.key === ' ') {
			e.preventDefault();
			if (!this.open) {
				this.#openPanel();
				await tick();
				this.#scrollActive();
				return;
			}
		}
		if (this.open) {
			this.panelKey(e);
		}
	};

	// Esc закрывает только список. Перехват на window — раньше всех: Modal
	// ловит Esc на window, SideDrawer — на document, а панель живёт в портале,
	// и остановка на ней самой SideDrawer не останавливала (F432).
	#escCapture = (e: KeyboardEvent) => {
		if (e.key !== 'Escape') return;
		e.preventDefault();
		e.stopPropagation();
		this.#close();
		this.triggerEl?.focus();
	};

	panelKey = (e: KeyboardEvent) => {
		if (e.key === 'ArrowDown') {
			e.preventDefault();
			this.activeIndex = this.#nextEnabled(this.activeIndex, 1);
			this.#scrollActive();
		} else if (e.key === 'ArrowUp') {
			e.preventDefault();
			this.activeIndex = this.#nextEnabled(this.activeIndex, -1);
			this.#scrollActive();
		} else if (e.key === 'Home') {
			e.preventDefault();
			this.activeIndex = this.#firstEnabled();
			this.#scrollActive();
		} else if (e.key === 'End') {
			e.preventDefault();
			const options = this.src.options();
			for (let i = options.length - 1; i >= 0; i--) {
				if (!options[i].disabled) { this.activeIndex = i; break; }
			}
			this.#scrollActive();
		} else if (e.key === 'Enter') {
			e.preventDefault();
			if (this.activeIndex >= 0) this.selectIndex(this.activeIndex);
		}
	};

	#scrollActive() {
		if (!this.panelEl || this.activeIndex < 0) return;
		const item = this.panelEl.querySelector<HTMLElement>(`[data-idx="${this.activeIndex}"]`);
		item?.scrollIntoView({ block: 'nearest' });
	}

	#clickOutside = (e: MouseEvent) => {
		if (!this.open) return;
		const t = e.target as Node | null;
		// panelEl ref still resolves correctly even when portaled to body.
		if (t && (this.triggerEl?.contains(t) || this.panelEl?.contains(t))) return;
		this.#close();
	};
}
