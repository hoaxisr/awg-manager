/**
 * Поведение окна Modal: как оно закрывается (Esc, крестик, подложка,
 * несохранённые правки) и место в стеке окон с фокусом. Создавать при
 * инициализации компонента: внутри эффекты.
 */
import { holdFocus, openWindow, takesEscape } from './windows';

interface Source {
    open: () => boolean;
    closeOnBackdrop: () => boolean;
    hasUnsavedChanges: () => (() => boolean) | undefined;
    onclose: () => () => void;
}

export class ModalDismiss {
    confirmOpen = $state(false);
    backdropEl = $state<HTMLElement | null>(null);

    // Tracks whether the current pointer gesture started on the backdrop.
    // Without this, a drag that begins inside .modal-card (text selection,
    // slider, etc.) and releases on the dimmed area would close the modal
    // — a classic accidental-dismiss bug. We require BOTH pointerdown and
    // click to land on the backdrop element itself.
    #pointerDownOnBackdrop = false;
    // Снятие со стека — в teardown эффекта, поэтому размонтирование открытой
    // модалки (её вырезали из разметки) учитывается наравне с закрытием.
    readonly #instanceId = Symbol('modal');
    // Кто был в фокусе до открытия. Запоминается до отрисовки окна: поле внутри
    // может забрать фокус сразу.
    #opener: Element | null = null;

    constructor(private src: Source) {
        $effect(() => {
            if (!src.open()) this.confirmOpen = false;
        });
        $effect(() => {
            if (src.open()) return openWindow(this.#instanceId);
        });
        $effect.pre(() => {
            if (src.open()) this.#opener = document.activeElement;
        });
    }

    attemptClose = () => {
        let dirty = false;
        try {
            dirty = this.src.hasUnsavedChanges()?.() === true;
        } catch {
            // Treat thrown check as clean — better to let the user out than trap
            // them in a modal whose dirty detector is broken.
            dirty = false;
        }
        if (dirty) {
            this.confirmOpen = true;
        } else {
            this.src.onclose()();
        }
    };

    keydown = (e: KeyboardEvent) => {
        if (this.confirmOpen) return; // ConfirmModal owns Esc while open
        if (takesEscape(this.#instanceId, e)) this.attemptClose();
    };

    // На карточку, а не на подложку: та по Enter и пробелу закрывает окно.
    windowFocus = (card: HTMLElement) => holdFocus(card, this.#instanceId, this.#opener);

    backdropPointerDown = (e: PointerEvent) => {
        this.#pointerDownOnBackdrop = e.target === this.backdropEl;
    };

    backdropClick = (e: MouseEvent) => {
        if (!this.src.closeOnBackdrop()) return;
        if (this.confirmOpen) return; // ConfirmModal owns dismissal while open
        if (e.target !== this.backdropEl) return;
        if (!this.#pointerDownOnBackdrop) return;
        this.#pointerDownOnBackdrop = false;
        this.attemptClose();
    };

    backdropKeydown = (e: KeyboardEvent) => {
        if (!this.src.closeOnBackdrop()) return;
        if (this.confirmOpen) return;
        if (e.target !== this.backdropEl) return;
        if (e.key !== 'Enter' && e.key !== ' ') return;
        e.preventDefault();
        this.attemptClose();
    };
}
