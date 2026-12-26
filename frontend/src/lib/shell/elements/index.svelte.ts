// Компоненты панели для страниц сторонних компонентов: те же, что у своих страниц, но как элементы
// `<awgm-…>` — чем собран бандл автора, неважно. Список и имена — контракт (MODULES.md §6).
import { mount, unmount, type Component } from 'svelte';
import { Checkbox, Dropdown, Input, Toggle } from '$lib/components/ui';
import BadgeElement from './BadgeElement.svelte';
import ButtonElement from './ButtonElement.svelte';

type Kind = 'string' | 'number' | 'boolean' | 'object';
type Fields = Record<string, Kind>;

const FIELD: Fields = { label: 'string', hint: 'string', help: 'string', error: 'string', disabled: 'boolean', required: 'boolean', name: 'string', fullWidth: 'boolean', ariaLabel: 'string' };

const ELEMENTS: Record<string, [Component<never>, Fields]> = {
	'awgm-button': [ButtonElement, { label: 'string', variant: 'string', type: 'string', disabled: 'boolean', loading: 'boolean', href: 'string', ariaLabel: 'string' }],
	'awgm-input': [Input, { ...FIELD, value: 'string', type: 'string', placeholder: 'string', readonly: 'boolean', autocomplete: 'string', spellcheck: 'boolean', min: 'string', max: 'string', step: 'string', maxlength: 'number', rows: 'number' }],
	'awgm-dropdown': [Dropdown, { ...FIELD, value: 'string', options: 'object', placeholder: 'string' }],
	'awgm-toggle': [Toggle, { checked: 'boolean', label: 'string', hint: 'string', help: 'string', disabled: 'boolean', ariaLabel: 'string' }],
	'awgm-checkbox': [Checkbox, { checked: 'boolean', label: 'string', hideLabel: 'boolean', disabled: 'boolean' }],
	'awgm-badge': [BadgeElement, { label: 'string', state: 'string' }],
};

/** Поля, без которых компонент не работает. */
const EMPTY: Record<string, unknown> = { checked: false, value: '', options: [] };

const attribute = (field: string) => field.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`);

function fromAttribute(kind: Kind, text: string | null): unknown {
	if (kind === 'boolean') return text !== null && text !== 'false';
	if (text === null) return undefined;
	return kind === 'number' ? Number(text) : text;
}

function define(tag: string, component: Component<never>, fields: Fields): void {
	const byAttribute = new Map(Object.keys(fields).filter((f) => fields[f] !== 'object').map((f) => [attribute(f), f]));

	class PanelElement extends HTMLElement {
		static observedAttributes = [...byAttribute.keys()];

		static {
			for (const field of Object.keys(fields))
				Object.defineProperty(this.prototype, field, {
					configurable: true,
					enumerable: true,
					get(this: PanelElement) {
						return this.#props[field];
					},
					set(this: PanelElement, value: unknown) {
						this.#props[field] = value ?? EMPTY[field];
					},
				});
		}

		#props = $state<Record<string, unknown>>({
			...Object.fromEntries(Object.entries(EMPTY).filter(([f]) => f in fields)),
			// Спиннера у этого переключателя нет, место под него — отступ слева.
			...(tag === 'awgm-toggle' && { spinner: 'none' }),
			// Свои `input` и `change` полей всплывают сами; у списка выбора их нет.
			onchange: (value: unknown) => {
				if (tag !== 'awgm-dropdown') return;
				this.#props.value = value;
				this.dispatchEvent(new Event('change', { bubbles: true }));
			},
		});
		#mounted: object | undefined;

		constructor() {
			super();
			// Поставлен первым: обработчик автора уже читает новое значение.
			for (const event of ['input', 'change'])
				this.addEventListener(event, ({ target }) => {
					if (!(target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement)) return;
					if (fields.checked) this.#props.checked = (target as HTMLInputElement).checked;
					else this.#props.value = target.value;
				});
		}

		connectedCallback() {
			// Обёртка в раскладке не участвует: внутри — тот же компонент, что на своих страницах.
			this.style.display = 'contents';
			this.#mounted ??= mount(component as Component<Record<string, unknown>>, { target: this, props: this.#props });
		}

		disconnectedCallback() {
			if (this.#mounted) void unmount(this.#mounted);
			this.#mounted = undefined;
		}

		attributeChangedCallback(name: string, _: string | null, text: string | null) {
			const field = byAttribute.get(name)!;
			this.#props[field] = fromAttribute(fields[field], text) ?? EMPTY[field];
		}
	}

	customElements.define(tag, PanelElement);
}

for (const [tag, [component, fields]] of Object.entries(ELEMENTS)) if (!customElements.get(tag)) define(tag, component, fields);
