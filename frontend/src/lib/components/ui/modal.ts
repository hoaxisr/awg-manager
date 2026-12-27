import type { Snippet } from 'svelte';

export interface ModalProps {
    open: boolean;
    title: string;
    /** Абзац под заголовком, как в диалогах роутера. */
    description?: string;
    /**
     * `editor` — окно-редактор в стиле роутера: крупный заголовок (24px, 700),
     * кнопки слева внизу, на телефоне (≤760px) — на весь экран.
     */
    variant?: 'default' | 'editor';
    size?: 'sm' | 'md' | 'lg' | 'xl' | 'wide';
    width?: string;
    allowMaximize?: boolean;
    resizable?: boolean;
    /** When `fill`, body does not scroll — children manage their own scroll regions. */
    bodyLayout?: 'default' | 'fill';
    onclose: () => void;
    /** Omitted = no body: the section is skipped so it can't leave an empty padded strip. */
    children?: Snippet;
    actions?: Snippet;
    /**
     * Close the modal when the user clicks the dimmed backdrop.
     * Disable for forms with unsaved input where an accidental
     * outside click would lose state — pair with an explicit
     * cancel button + Esc handling (Esc stays enabled regardless).
     */
    closeOnBackdrop?: boolean;
    /**
     * Returns true if the embedded form has unsaved user input. When provided
     * and returns true, the backdrop click, Esc keypress, and the close-X button
     * show a ConfirmModal before invoking onclose. The explicit footer Cancel
     * button is sacred — it bypasses this and calls onclose directly, treating
     * the click as the user's deliberate discard gesture.
     */
    hasUnsavedChanges?: () => boolean;
    /**
     * Explicit body min-height (CSS length). The default body is
     * `flex:1; min-height:0`, which lets it collapse to ~padding height when
     * its content streams in AFTER open (e.g. the switch-progress step list).
     * Set this to pin a minimum so such content can't be clipped to a strip.
     */
    bodyMinHeight?: string;
}

export const sizeClasses = {
    sm: 'max-w-sm',
    md: 'max-w-md',
    lg: 'max-w-lg',
    xl: 'max-w-xl',
    wide: 'max-w-wide',
};
