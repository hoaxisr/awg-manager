// Свойства `Button.svelte`.
import type { Snippet } from 'svelte';

export type ButtonVariant = 'primary' | 'secondary' | 'ghost' | 'danger' | 'success' | 'outline-danger' | 'outline-primary' | 'link' | 'link-danger';
export type ButtonSize = 'sm' | 'md';

export interface ButtonProps {
	variant?: ButtonVariant;
	size?: ButtonSize;
	type?: 'button' | 'submit' | 'reset';
	disabled?: boolean;
	loading?: boolean;
	fullWidth?: boolean;
	href?: string;
	target?: string;
	rel?: string;
	iconBefore?: Snippet;
	iconAfter?: Snippet;
	onclick?: (e: MouseEvent) => void;
	title?: string;
	ariaLabel?: string;
	/** Только у `link`: раскрытие и своя раскладка строки. */
	class?: string;
	ariaExpanded?: boolean;
	ariaControls?: string;
	/** Кнопка раскрывает меню. */
	ariaHaspopup?: 'menu';
	children: Snippet;
}
