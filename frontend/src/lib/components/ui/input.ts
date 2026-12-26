// Свойства `Input.svelte`.
import type { Snippet } from 'svelte';
import type { HTMLInputAttributes } from 'svelte/elements';

export type InputType = 'text' | 'email' | 'password' | 'number' | 'search' | 'url' | 'tel';
export type InputAutocomplete = HTMLInputAttributes['autocomplete'];

export interface InputProps {
	type?: InputType;
	value?: string;
	placeholder?: string;
	label?: string;
	ariaLabel?: string;
	/** id текста на странице, который скринридер читает вместе с полем. */
	describedBy?: string;
	hint?: string;
	/** Пояснение за значком «?» у подписи (как в интерфейсе роутера). */
	help?: string;
	error?: string;
	disabled?: boolean;
	required?: boolean;
	readonly?: boolean;
	autocomplete?: InputAutocomplete;
	name?: string;
	id?: string;
	/** Нижняя граница для type="number" (проксируется в input). */
	min?: string;
	/** Верхняя граница для type="number" (проксируется в input). */
	max?: string;
	/** Шаг для type="number" (проксируется в input). */
	step?: string;
	/** Клавиатура на телефоне, когда `type` её не задаёт: число без стрелок — text + numeric. */
	inputmode?: 'numeric';
	/** Проверка орфографии браузером (проксируется в input); для адресов и доменов — false. */
	spellcheck?: boolean;
	maxlength?: number;
	/** Несколько строк: столько видно сразу, поле можно растянуть. `type`, `prefix` и `suffix` тогда не действуют. */
	rows?: number;
	/** Фокус сюда при открытии окна Modal. */
	autofocus?: boolean;
	prefix?: Snippet;
	suffix?: Snippet;
	fullWidth?: boolean;
	onchange?: (v: string) => void;
	oninput?: (v: string) => void;
	onblur?: () => void;
}
